//! Turns a stored request into bytes on the wire, plus cURL import and export.
use crate::model::{Auth, Body, FileBody, Kv, Request, Scopes, Url};
use crate::store::Settings;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::json;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ureq::http::{HeaderValue, Request as HttpRequest, StatusCode, header};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, SendBody};

const MAX_BODY: usize = 256 << 20;
const MAX_REDIRECTS: usize = 10;

/// A body is a list of pieces, so uploads are streamed from disk instead of loaded into memory.
#[derive(Clone)]
pub enum Piece {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// A request with every variable resolved.
pub struct Prepared {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<Piece>,
}

pub struct Response {
    pub status: u16,
    pub reason: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub time: Duration,
}

/// Holds the connection pool and cookies. Cloning it is cheap.
#[allow(deprecated)] // `ring` keeps the app smaller; rustls would prefer its larger post-quantum backend
pub fn agent(settings: &Settings) -> Agent {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .disable_verification(!settings.verify_tls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .max_redirects(0) // `send` follows them itself, because it can replay request bodies
        .max_redirects_will_error(false)
        .timeout_global((settings.timeout > 0).then(|| Duration::from_secs(settings.timeout)))
        .user_agent(concat!("dak/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

pub fn prepare(request: &Request, auth: Option<&Auth>, vars: &Scopes) -> Result<Prepared, String> {
    let mut url = vars.resolve(request.url.raw.trim());
    for kv in request.url.variable.iter().filter(|kv| kv.active()) {
        let (base, query) = url.split_at(url.find(['?', '#']).unwrap_or(url.len()));
        let name = format!(":{}", kv.key);
        let value = vars.resolve(&kv.value);
        let base: Vec<&str> = base.split('/').map(|part| if part == name { &value } else { part }).collect();
        url = base.join("/") + query;
    }
    if url.is_empty() {
        return Err("Enter a URL first.".into());
    }
    if let Some(at) = url.find("{{") {
        let name = url[at..].split("}}").next().unwrap_or_default().trim_start_matches('{');
        return Err(format!("The variable \"{name}\" in the URL has no value. Set it, or select an environment."));
    }
    if !url.contains("://") {
        url.insert_str(0, "http://");
    }
    let mut url = url::Url::parse(&url).map_err(|e| format!("Invalid URL {url}: {e}"))?;
    url.set_fragment(None);

    let resolve = |kv: &Kv| (vars.resolve(&kv.key), vars.resolve(&kv.value));
    let mut headers: Vec<(String, String)> = request.headers.iter().filter(|kv| kv.active()).map(resolve).collect();
    // Added headers never replace ones the user wrote.
    let mut add = |name: &str, value: String| {
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
            headers.push((name.into(), value));
        }
    };

    if let Some(auth) = auth {
        let get = |name| vars.resolve(&auth.get(name));
        match auth.kind.as_str() {
            "noauth" => {}
            "bearer" => add("Authorization", format!("Bearer {}", get("token"))),
            "basic" => {
                let login = BASE64_STANDARD.encode(format!("{}:{}", get("username"), get("password")));
                add("Authorization", format!("Basic {login}"));
            }
            "oauth2" => {
                let token = get("accessToken");
                if token.is_empty() {
                    return Err("OAuth 2.0 needs an access token. Paste one in the Auth tab.".into());
                }
                add("Authorization", format!("Bearer {token}"));
            }
            "apikey" if auth.get("in") == "query" => {
                url.query_pairs_mut().append_pair(&get("key"), &get("value"));
            }
            "apikey" => add(&get("key"), get("value")),
            other => return Err(format!("Auth type \"{other}\" is not supported. Choose another in the Auth tab.")),
        }
    }

    let mut body = vec![];
    if let Some(content) = &request.body {
        let (kind, pieces) = encode_body(content, vars)?;
        if !kind.is_empty() {
            add("Content-Type", kind);
        }
        body = pieces;
    }
    Ok(Prepared { method: vars.resolve(&request.method), url: url.into(), headers, body })
}

/// Returns the default content type and the body pieces.
fn encode_body(body: &Body, vars: &Scopes) -> Result<(String, Vec<Piece>), String> {
    let bytes = |text: String| vec![Piece::Bytes(text.into_bytes())];
    Ok(match body.mode() {
        "none" => (String::new(), vec![]),
        "raw" => {
            let kind = match body.language() {
                "json" => "application/json",
                "xml" => "application/xml",
                "html" => "text/html",
                "javascript" => "application/javascript",
                _ => "text/plain",
            };
            (kind.into(), bytes(vars.resolve(&body.raw)))
        }
        "urlencoded" => {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for kv in body.urlencoded.iter().filter(|kv| kv.active()) {
                form.append_pair(&vars.resolve(&kv.key), &vars.resolve(&kv.value));
            }
            ("application/x-www-form-urlencoded".into(), bytes(form.finish()))
        }
        "graphql" => {
            let content = body.graphql.clone().unwrap_or_default();
            let variables = match vars.resolve(&content.variables) {
                text if text.trim().is_empty() => json!({}),
                text => serde_json::from_str(&text).map_err(|e| format!("GraphQL variables are not valid JSON: {e}"))?,
            };
            let query = vars.resolve(&content.query);
            ("application/json".into(), bytes(json!({ "query": query, "variables": variables }).to_string()))
        }
        "file" => match body.file.as_ref().map(|f| vars.resolve(&f.src)) {
            Some(path) if !path.is_empty() => ("application/octet-stream".into(), vec![Piece::File(path.into())]),
            _ => return Err("Choose a file for the request body.".into()),
        },
        "formdata" => {
            let boundary = format!("----form{:032x}", fastrand::u128(..));
            let quoted = |text: &str| text.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
            let mut pieces = vec![];
            for kv in body.formdata.iter().filter(|kv| kv.active()) {
                let start = format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"",
                    quoted(&vars.resolve(&kv.key))
                );
                if !kv.is("file") {
                    pieces.push(Piece::Bytes(format!("{start}\r\n\r\n{}\r\n", vars.resolve(&kv.value)).into_bytes()));
                    continue;
                }
                for file in kv.files() {
                    let path = PathBuf::from(vars.resolve(file));
                    let name = quoted(&path.file_name().unwrap_or_default().to_string_lossy());
                    let kind = "Content-Type: application/octet-stream";
                    pieces.push(Piece::Bytes(format!("{start}; filename=\"{name}\"\r\n{kind}\r\n\r\n").into_bytes()));
                    pieces.push(Piece::File(path));
                    pieces.push(Piece::Bytes(b"\r\n".to_vec()));
                }
            }
            pieces.push(Piece::Bytes(format!("--{boundary}--\r\n").into_bytes()));
            (format!("multipart/form-data; boundary={boundary}"), pieces)
        }
        other => return Err(format!("Body type \"{other}\" is not supported.")),
    })
}

fn open_body(body: &[Piece]) -> Result<(u64, Box<dyn Read + '_>), String> {
    let mut len = 0;
    let mut reader: Box<dyn Read> = Box::new(io::empty());
    for piece in body {
        match piece {
            Piece::Bytes(bytes) => {
                len += bytes.len() as u64;
                reader = Box::new(reader.chain(bytes.as_slice()));
            }
            Piece::File(path) => {
                let fail = |e: io::Error| format!("Cannot read {}: {e}", path.display());
                let file = File::open(path).map_err(fail)?;
                len += file.metadata().map_err(fail)?.len();
                reader = Box::new(reader.chain(file));
            }
        }
    }
    Ok((len, reader))
}

pub fn send(agent: &Agent, request: &Prepared, follow: bool, cancel: &AtomicBool) -> Result<Response, String> {
    let started = Instant::now();
    let mut url = url::Url::parse(&request.url).map_err(|e| e.to_string())?;
    let mut method = request.method.as_str();
    let mut headers = request.headers.clone();
    let mut body = request.body.as_slice();
    let mut redirects = 0;
    loop {
        let (len, mut reader) = open_body(body)?;
        let mut http = HttpRequest::builder().method(method).uri(url.as_str());
        for (name, value) in &headers {
            if !name.eq_ignore_ascii_case("content-length") {
                let value = HeaderValue::from_bytes(value.as_bytes())
                    .map_err(|_| format!("Header \"{name}\" contains characters that are not allowed."))?;
                http = http.header(name, value);
            }
        }
        let has_body = len > 0 || matches!(method, "POST" | "PUT" | "PATCH");
        let sent = if has_body {
            let content = SendBody::from_reader(&mut reader);
            agent.run(http.header(header::CONTENT_LENGTH, len).body(content).map_err(|e| e.to_string())?)
        } else {
            agent.run(http.body(()).map_err(|e| e.to_string())?)
        };
        let mut reply = sent.map_err(|e| e.to_string())?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }

        let status = reply.status();
        let target = reply.headers().get(header::LOCATION).and_then(|l| url.join(l.to_str().ok()?).ok());
        if let (true, Some(next), 301 | 302 | 303 | 307 | 308) = (follow, target, status.as_u16()) {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err(format!("Stopped after {MAX_REDIRECTS} redirects."));
            }
            let to_get = match status {
                StatusCode::SEE_OTHER => method != "HEAD",
                StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => method == "POST",
                _ => false,
            };
            if to_get {
                (method, body) = ("GET", &[]);
                headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            }
            if next.origin() != url.origin() {
                // Never leak credentials to another site.
                headers.retain(|(k, _)| !["authorization", "cookie", "host"].contains(&k.to_ascii_lowercase().as_str()));
            }
            url = next;
            continue;
        }

        let headers = reply.headers().iter();
        let headers = headers.map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
        let body = read_body(&mut reply.body_mut().with_config().limit(u64::MAX).reader(), cancel)?;
        let reason = status.canonical_reason().unwrap_or_default();
        return Ok(Response { status: status.as_u16(), reason, headers, body, time: started.elapsed() });
    }
}

fn read_body(reader: &mut impl Read, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut body = vec![];
    while reader.take(256 << 10).read_to_end(&mut body).map_err(|e| format!("Reading the response failed: {e}"))? > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        if body.len() > MAX_BODY {
            return Err(format!("The response is larger than {} MB.", MAX_BODY >> 20));
        }
    }
    body.shrink_to_fit();
    Ok(body)
}

/// Indents JSON without parsing it into objects, so big numbers and key order survive. `None` if it is not JSON.
pub fn pretty_json(source: &[u8]) -> Option<Vec<u8>> {
    serde_json::from_slice::<serde::de::IgnoredAny>(source).ok()?;
    let mut out = Vec::with_capacity(source.len() + source.len() / 2);
    let mut depth = 0;
    let (mut in_string, mut escaped) = (false, false);
    let new_line = |out: &mut Vec<u8>, depth: usize| {
        out.push(b'\n');
        out.resize(out.len() + depth * 2, b' ');
    };
    let mut bytes = source.iter().copied().filter(|b| *b != 0).peekable();
    while let Some(b) = bytes.next() {
        if in_string {
            out.push(b);
            in_string = escaped || b != b'"';
            escaped = !escaped && b == b'\\';
            continue;
        }
        match b {
            b' ' | b'\n' | b'\r' | b'\t' => {}
            b'{' | b'[' => {
                out.push(b);
                while bytes.next_if(u8::is_ascii_whitespace).is_some() {}
                if let Some(close) = bytes.next_if(|c| matches!(c, b'}' | b']')) {
                    out.push(close);
                } else {
                    depth += 1;
                    new_line(&mut out, depth);
                }
            }
            b'}' | b']' => {
                depth -= 1;
                new_line(&mut out, depth);
                out.push(b);
            }
            b',' => {
                out.push(b);
                new_line(&mut out, depth);
            }
            b':' => out.extend(b": "),
            _ => {
                in_string = b == b'"';
                out.push(b);
            }
        }
    }
    out.shrink_to_fit();
    Some(out)
}

pub fn to_curl(request: &Request, auth: Option<&Auth>, vars: &Scopes) -> Result<String, String> {
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let prepared = prepare(request, auth, vars)?;
    let mut out = format!("curl -X {} {}", prepared.method, quote(&prepared.url));
    let form = request.body.as_ref().filter(|b| b.mode() == "formdata");
    for (name, value) in &prepared.headers {
        // curl writes its own multipart header, with its own boundary.
        if form.is_none() || !name.eq_ignore_ascii_case("content-type") {
            out += &format!(" \\\n  -H {}", quote(&format!("{name}: {value}")));
        }
    }
    if let Some(form) = form {
        for kv in form.formdata.iter().filter(|kv| kv.active()) {
            let key = vars.resolve(&kv.key);
            if kv.is("file") {
                for file in kv.files() {
                    out += &format!(" \\\n  -F {}", quote(&format!("{key}=@{}", vars.resolve(file))));
                }
            } else {
                out += &format!(" \\\n  --form-string {}", quote(&format!("{key}={}", vars.resolve(&kv.value))));
            }
        }
        return Ok(out);
    }
    for piece in &prepared.body {
        out += &match piece {
            Piece::Bytes(bytes) => format!(" \\\n  --data-raw {}", quote(&String::from_utf8_lossy(bytes))),
            Piece::File(path) => format!(" \\\n  --data-binary {}", quote(&format!("@{}", path.display()))),
        };
    }
    Ok(out)
}

/// Splits a shell command into words, handling quotes, `$'…'` and line continuations.
fn shell_words(text: &str) -> Result<Vec<String>, String> {
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                // A single-line text box turns the newline of a continuation into a space.
                Some('\n' | ' ') if word.is_none() => {}
                Some('\r') => {}
                Some('\n') | None => {}
                Some(next) => word.get_or_insert_default().push(next),
            },
            '\'' | '"' => {
                let ansi = c == '\'' && word.as_deref().is_some_and(|w| w.ends_with('$'));
                let word = word.get_or_insert_default();
                if ansi {
                    word.pop();
                }
                loop {
                    let next = chars.next().ok_or("The command has an unclosed quote.")?;
                    if next == c {
                        break;
                    }
                    if next != '\\' || (c == '\'' && !ansi) {
                        word.push(next);
                        continue;
                    }
                    let escaped = chars.next().ok_or("The command has an unclosed quote.")?;
                    match (ansi, escaped) {
                        (true, 'n') => word.push('\n'),
                        (true, 'r') => word.push('\r'),
                        (true, 't') => word.push('\t'),
                        (true, 'u') => {
                            let hex: String = chars.by_ref().take(4).collect();
                            word.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                        }
                        (true, other) => word.push(other),
                        (false, '\n') => {}
                        (false, '"' | '\\' | '$' | '`') => word.push(escaped),
                        (false, other) => word.extend(['\\', other]),
                    }
                }
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

pub fn from_curl(command: &str) -> Result<Request, String> {
    let mut words = shell_words(command.trim())?.into_iter();
    if words.next().as_deref() != Some("curl") {
        return Err("The command must start with \"curl\".".into());
    }
    let (mut request, mut method, mut data) = (Request::default(), None, Vec::<String>::new());
    let (mut form, mut file, mut as_query, mut as_json) = (vec![], None, false, false);
    while let Some(word) = words.next() {
        // Split `--flag=value` and `-XPOST` into flag and value.
        let (flag, mut inline) = match word.split_once('=') {
            Some((flag, value)) if word.starts_with("--") => (flag.to_string(), Some(value.to_string())),
            _ if word.starts_with('-') && !word.starts_with("--") && word.is_char_boundary(2) && word.len() > 2 => {
                (word[..2].to_string(), Some(word[2..].to_string()))
            }
            _ => (word, None),
        };
        let mut value = || inline.take().or_else(|| words.next()).ok_or(format!("{flag} needs a value."));
        match flag.as_str() {
            "-X" | "--request" => method = Some(value()?),
            "-H" | "--header" => {
                let header = value()?;
                let (name, content) = header.split_once(':').unwrap_or((header.trim_end_matches(';'), ""));
                request.headers.push(Kv::new(name.trim(), content.trim()));
            }
            "-d" | "--data" | "--data-ascii" | "--data-binary" => {
                let text = value()?;
                match text.strip_prefix('@') {
                    Some(path) => file = Some(path.to_string()),
                    None => data.push(text),
                }
            }
            "--data-raw" => data.push(value()?),
            "--data-urlencode" => {
                let text = value()?;
                let (key, content) = text.split_once('=').unwrap_or(("", &text));
                let content: String = url::form_urlencoded::byte_serialize(content.as_bytes()).collect();
                data.push(if key.is_empty() { content } else { format!("{key}={content}") });
            }
            "--json" => {
                data.push(value()?);
                as_json = true;
            }
            "-F" | "--form" | "--form-string" => {
                let text = value()?;
                let (key, content) = text.split_once('=').ok_or("-F needs name=value.")?;
                let mut kv = Kv::new(key, content);
                if let Some(path) = content.strip_prefix('@').filter(|_| flag != "--form-string") {
                    kv.value.clear();
                    kv.kind = Some("file".into());
                    kv.src = path.split(';').next().unwrap_or_default().trim_matches('"').into();
                }
                form.push(kv);
            }
            "-u" | "--user" => {
                let login = value()?;
                let (user, password) = login.split_once(':').unwrap_or((&login, ""));
                let mut auth = Auth::new("basic");
                auth.set("username", user);
                auth.set("password", password);
                request.auth = Some(auth);
            }
            "-b" | "--cookie" => request.headers.push(Kv::new("Cookie", &value()?)),
            "-A" | "--user-agent" => request.headers.push(Kv::new("User-Agent", &value()?)),
            "-e" | "--referer" => request.headers.push(Kv::new("Referer", &value()?)),
            "--url" => request.url = Url::new(&value()?),
            "-G" | "--get" => as_query = true,
            "-I" | "--head" => method = Some("HEAD".into()),
            // Flags with a value that do not change the request itself.
            "-o" | "--output" | "-m" | "--max-time" | "--connect-timeout" | "-x" | "--proxy" | "-w" | "--write-out"
            | "-c" | "--cookie-jar" | "--retry" | "--cacert" | "-E" | "--cert" | "--key" | "--resolve" => {
                value()?;
            }
            other if other.starts_with('-') => {}
            _ => request.url = Url::new(&flag),
        }
    }
    if request.url.raw.is_empty() {
        return Err("The command has no URL.".into());
    }
    let has_type = |text: &str| {
        let kind = request.headers.iter().find(|kv| kv.key.eq_ignore_ascii_case("content-type"));
        kind.is_some_and(|kv| kv.value.contains(text))
    };
    let data = (!data.is_empty()).then(|| data.join("&"));
    if let (true, Some(query)) = (as_query, &data) {
        let mark = if request.url.raw.contains('?') { '&' } else { '?' };
        request.url = Url::new(&format!("{}{mark}{query}", request.url.raw));
    } else if !form.is_empty() {
        request.body = Some(Body { mode: "formdata".into(), formdata: form, ..Body::default() });
    } else if let Some(src) = file {
        let file = FileBody { src, ..FileBody::default() };
        request.body = Some(Body { mode: "file".into(), file: Some(file), ..Body::default() });
    } else if let Some(text) = data {
        let is_json = as_json || has_type("json") || text.trim_start().starts_with(['{', '[']);
        let is_form = has_type("x-www-form-urlencoded") || !request.headers.iter().any(|kv| kv.key.eq_ignore_ascii_case("content-type"));
        request.body = Some(if !is_json && is_form {
            let rows = url::form_urlencoded::parse(text.as_bytes()).map(|(k, v)| Kv::new(&k, &v)).collect();
            Body { mode: "urlencoded".into(), urlencoded: rows, ..Body::default() }
        } else {
            Body::raw(text, if is_json { "json" } else { "text" })
        });
    }
    let default = if request.body.is_some() { "POST" } else { "GET" };
    request.method = method.unwrap_or_else(|| default.into());
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_url_auth_and_body() {
        let vars = Scopes { env: vec![Kv::new("base", "h.io"), Kv::new("t", "s3")], ..Scopes::default() };
        let mut request = Request::new("POST", "{{base}}/a b/:id?q=x y");
        request.url.variable[0].value = "7".into();
        request.body = Some(Body::raw(r#"{"k":"{{t}}"}"#.into(), "json"));
        let mut auth = Auth::new("bearer");
        auth.set("token", "{{t}}");
        let p = prepare(&request, Some(&auth), &vars).unwrap();
        assert_eq!(p.url, "http://h.io/a%20b/7?q=x%20y");
        assert!(p.headers.contains(&("Authorization".into(), "Bearer s3".into())));
        assert!(p.headers.contains(&("Content-Type".into(), "application/json".into())));
        assert!(matches!(&p.body[0], Piece::Bytes(b) if b == br#"{"k":"s3"}"#));
        assert!(prepare(&Request::new("GET", "{{nope}}/x"), None, &vars).is_err());
        assert!(prepare(&request, Some(&Auth::new("awsv4")), &vars).is_err());
    }

    #[test]
    fn curl_import() {
        let r = from_curl("curl -XPOST 'https://h.io/x?a=1' \\\n  -H 'X-A: b' --data-raw $'{\"a\":\"it\\'s\"}' --compressed").unwrap();
        assert_eq!((r.method.as_str(), r.url.query.len(), r.headers.len()), ("POST", 1, 1));
        assert_eq!(r.body.unwrap().raw, r#"{"a":"it's"}"#);
        let r = from_curl("curl h.io -d a=1 -d 'b=x%20y' -u me:pw").unwrap();
        assert_eq!((r.method.as_str(), r.body.unwrap().urlencoded[1].value.as_str()), ("POST", "x y"));
        assert_eq!(r.auth.unwrap().get("password"), "pw");
        let r = from_curl("curl -F 'f=@/tmp/a.png;type=image/png' -F n=1 h.io").unwrap();
        assert_eq!(r.body.unwrap().formdata[0].files(), ["/tmp/a.png"]);
        assert_eq!(from_curl("curl -G h.io -d q=1").unwrap().url.raw, "h.io?q=1");
        assert_eq!(from_curl("curl h.io \\   -H 'A: 1'").unwrap().headers.len(), 1);
        assert!(from_curl("curl 'h.io").is_err());
    }

    #[test]
    fn curl_export_reads_back() {
        let mut request = Request::new("PUT", "https://h.io/x");
        request.body = Some(Body::raw(r#"{"a":"it's"}"#.into(), "json"));
        let back = from_curl(&to_curl(&request, None, &Scopes::default()).unwrap()).unwrap();
        assert_eq!((back.method.as_str(), back.body.unwrap().raw), ("PUT", request.body.unwrap().raw));
    }

    #[test]
    fn pretty_json_keeps_numbers_and_strings() {
        let out = pretty_json(br#"{"a":[1,{ }, 12345678901234567890.10],"b":"x\",{"}"#).unwrap();
        let want = "{\n  \"a\": [\n    1,\n    {},\n    12345678901234567890.10\n  ],\n  \"b\": \"x\\\",{\"\n}";
        assert_eq!(String::from_utf8(out).unwrap(), want);
        assert!(pretty_json(b"<html>").is_none());
    }
}
