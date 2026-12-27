//! Postman v2.1 data model. Unknown fields are kept in `extra`, so import → export loses nothing.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

type Extra = Map<String, Value>;
pub const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

/// Ids only live in memory; they tie open tabs to items in the tree.
pub fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Collection {
    #[serde(skip, default = "next_id")]
    pub id: u64,
    pub info: Info,
    #[serde(default, deserialize_with = "nullable")]
    pub item: Vec<Item>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub event: Vec<Event>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub variable: Vec<Kv>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Info {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub schema: String,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Collection {
    pub fn new(name: &str) -> Self {
        Self {
            id: next_id(),
            info: Info { name: name.into(), schema: SCHEMA.into(), extra: Extra::new() },
            item: vec![],
            event: vec![],
            variable: vec![],
            auth: None,
            extra: Extra::new(),
        }
    }
}

/// A folder (`item` is set) or a request (`request` is set).
#[derive(Clone, Serialize, Deserialize)]
pub struct Item {
    #[serde(skip, default = "next_id")]
    pub id: u64,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Vec<Item>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Request>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub event: Vec<Event>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Item {
    fn new(name: &str, item: Option<Vec<Item>>, request: Option<Request>) -> Self {
        Self { id: next_id(), name: name.into(), item, request, event: vec![], auth: None, extra: Extra::new() }
    }
    pub fn folder(name: &str) -> Self {
        Self::new(name, Some(vec![]), None)
    }
    pub fn request(name: &str, request: Request) -> Self {
        Self::new(name, None, Some(request))
    }
    pub fn duplicate(&self) -> Self {
        fn renew(item: &mut Item) {
            item.id = next_id();
            item.item.iter_mut().flatten().for_each(renew);
        }
        let mut copy = self.clone();
        renew(&mut copy);
        copy
    }
}

pub fn find(items: &[Item], id: u64) -> Option<&Item> {
    items.iter().find_map(|i| if i.id == id { Some(i) } else { find(i.item.as_deref()?, id) })
}

pub fn find_mut(items: &mut [Item], id: u64) -> Option<&mut Item> {
    items.iter_mut().find_map(|i| if i.id == id { Some(i) } else { find_mut(i.item.as_deref_mut()?, id) })
}

pub fn remove(items: &mut Vec<Item>, id: u64) -> Option<Item> {
    match items.iter().position(|i| i.id == id) {
        Some(at) => Some(items.remove(at)),
        None => items.iter_mut().find_map(|i| remove(i.item.as_mut()?, id)),
    }
}

/// Inserts next to the item `after`; hands `new` back if `after` is not in this tree.
pub fn insert_after(items: &mut Vec<Item>, after: u64, mut new: Item) -> Option<Item> {
    if let Some(at) = items.iter().position(|i| i.id == after) {
        items.insert(at + 1, new);
        return None;
    }
    for children in items.iter_mut().filter_map(|i| i.item.as_mut()) {
        new = insert_after(children, after, new)?;
    }
    Some(new)
}

/// Positions leading to `id`, outermost first.
pub fn path_to(items: &[Item], id: u64) -> Option<Vec<usize>> {
    items.iter().enumerate().find_map(|(at, i)| {
        if i.id == id {
            return Some(vec![at]);
        }
        let mut path = path_to(i.item.as_deref()?, id)?;
        path.insert(0, at);
        Some(path)
    })
}

/// Items along a path from `path_to`, outermost first. Shorter than `path` if it no longer fits the tree.
pub fn walk<'a>(mut items: &'a [Item], path: &[usize]) -> Vec<&'a Item> {
    let mut found = vec![];
    for &at in path {
        let Some(item) = items.get(at) else { break };
        found.push(item);
        items = item.item.as_deref().unwrap_or_default();
    }
    found
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(from = "AnyRequest")]
pub struct Request {
    pub method: String,
    pub url: Url,
    #[serde(rename = "header")]
    pub headers: Vec<Kv>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Body>,
    /// `None` inherits from the parent folder or collection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Request {
    pub fn new(method: &str, url: &str) -> Self {
        Self { method: method.into(), url: Url::new(url), ..Self::default() }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AnyRequest {
    Url(String),
    Full {
        method: Option<String>,
        #[serde(default, deserialize_with = "nullable")]
        url: Url,
        #[serde(default, deserialize_with = "headers")]
        header: Vec<Kv>,
        body: Option<Body>,
        auth: Option<Auth>,
        #[serde(flatten)]
        extra: Extra,
    },
}

impl From<AnyRequest> for Request {
    fn from(any: AnyRequest) -> Self {
        match any {
            AnyRequest::Url(url) => Self::new("GET", &url),
            AnyRequest::Full { method, url, header, body, auth, extra } => {
                Self { method: method.unwrap_or_else(|| "GET".into()), url, headers: header, body, auth, extra }
            }
        }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(from = "AnyUrl")]
pub struct Url {
    pub raw: String,
    pub query: Vec<Kv>,
    /// Values for `:name` path segments.
    pub variable: Vec<Kv>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AnyUrl {
    Raw(String),
    Parts {
        #[serde(default, deserialize_with = "nullable")]
        raw: String,
        protocol: Option<String>,
        #[serde(default)]
        host: Value,
        port: Option<String>,
        #[serde(default)]
        path: Value,
        #[serde(default, deserialize_with = "nullable")]
        query: Vec<Kv>,
        #[serde(default, deserialize_with = "nullable")]
        variable: Vec<Kv>,
    },
}

impl From<AnyUrl> for Url {
    fn from(any: AnyUrl) -> Self {
        let join = |v: Value, sep: &str| match v {
            Value::Array(parts) => parts.iter().map(|p| p.as_str().unwrap_or_default()).collect::<Vec<_>>().join(sep),
            Value::String(text) => text,
            _ => String::new(),
        };
        match any {
            AnyUrl::Raw(raw) => Self::new(&raw),
            AnyUrl::Parts { raw, protocol, host, port, path, query, variable } if raw.is_empty() => {
                let protocol = protocol.map_or(String::new(), |p| p + "://");
                let port = port.map_or(String::new(), |p| format!(":{p}"));
                let path = join(path, "/");
                let slash = if path.is_empty() || path.starts_with('/') { "" } else { "/" };
                let raw = format!("{protocol}{}{port}{slash}{path}", join(host, "."));
                let mut url = Self { raw, query, variable };
                url.query_edited();
                url
            }
            AnyUrl::Parts { raw, query, variable, .. } => {
                let mut url = Self { raw, query, variable };
                if url.query.is_empty() {
                    url.raw_edited();
                }
                url
            }
        }
    }
}

impl Serialize for Url {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Postman's importer reads the split parts, so write them next to `raw`.
        let base = self.base();
        let (protocol, rest) = base.split_once("://").map_or((None, base), |(p, r)| (Some(p), r));
        let (host, path) = rest.split_once('/').map_or((rest, None), |(h, p)| (h, Some(p)));
        let (host, port) = match host.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
            _ => (host, None),
        };
        let host: Vec<&str> = if host.contains("{{") { vec![host] } else { host.split('.').collect() };
        let mut out = json!({ "raw": self.raw, "host": host });
        if let Some(protocol) = protocol {
            out["protocol"] = protocol.into();
        }
        if let Some(port) = port {
            out["port"] = port.into();
        }
        if let Some(path) = path {
            out["path"] = path.split('/').collect();
        }
        if !self.query.is_empty() {
            out["query"] = json!(self.query);
        }
        if !self.variable.is_empty() {
            out["variable"] = json!(self.variable);
        }
        out.serialize(s)
    }
}

impl Url {
    pub fn new(raw: &str) -> Self {
        let mut url = Self { raw: raw.into(), ..Self::default() };
        url.raw_edited();
        url
    }

    /// The URL without query and fragment.
    fn base(&self) -> &str {
        self.raw.split(['?', '#']).next().unwrap_or_default()
    }

    /// Call after `raw` changed: rebuilds the query and path-variable tables from it.
    pub fn raw_edited(&mut self) {
        let raw = self.raw.split('#').next().unwrap_or_default();
        let query = raw.split_once('?').map_or("", |(_, q)| q);
        let mut old = std::mem::take(&mut self.query);
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let known = old.iter().position(|kv| !kv.disabled && kv.key == key);
            let mut kv = known.map_or_else(Kv::default, |at| old.remove(at));
            (kv.key, kv.value) = (key.into(), value.into());
            self.query.push(kv);
        }
        self.query.extend(old.into_iter().filter(|kv| kv.disabled));

        let mut old = std::mem::take(&mut self.variable);
        let names: Vec<String> =
            self.base().split('/').filter_map(|s| s.strip_prefix(':')).filter(|n| !n.is_empty()).map(Into::into).collect();
        for name in names {
            let known = old.iter().position(|kv| kv.key == name);
            self.variable.push(known.map_or_else(|| Kv::new(&name, ""), |at| old.remove(at)));
        }
    }

    /// Call after `query` changed: rebuilds `raw` from it.
    pub fn query_edited(&mut self) {
        let fragment = self.raw.split_once('#').map_or(String::new(), |(_, f)| format!("#{f}"));
        let query: Vec<String> =
            self.query.iter().filter(|kv| kv.active()).map(|kv| format!("{}={}", kv.key, kv.value)).collect();
        let mark = if query.is_empty() { "" } else { "?" };
        self.raw = format!("{}{mark}{}{fragment}", self.base(), query.join("&"));
    }
}

/// One row of any key/value table: header, query, variable or form field.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Kv {
    #[serde(default, deserialize_with = "text")]
    pub key: String,
    #[serde(default, deserialize_with = "text")]
    pub value: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// "file" for form-data files, "secret" for masked variables.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Form-data file path (string, list or null).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub src: Value,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Kv {
    pub fn new(key: &str, value: &str) -> Self {
        Self { key: key.into(), value: value.into(), ..Self::default() }
    }
    pub fn active(&self) -> bool {
        !self.disabled && !self.key.is_empty()
    }
    pub fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }
    pub fn files(&self) -> Vec<&str> {
        match &self.src {
            Value::String(path) => vec![path],
            Value::Array(paths) => paths.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Body {
    #[serde(default, deserialize_with = "nullable")]
    pub mode: String,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "String::is_empty")]
    pub raw: String,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub urlencoded: Vec<Kv>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Vec::is_empty")]
    pub formdata: Vec<Kv>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileBody>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<GraphQl>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub options: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct FileBody {
    #[serde(default, deserialize_with = "nullable")]
    pub src: String,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct GraphQl {
    #[serde(default, deserialize_with = "nullable")]
    pub query: String,
    #[serde(default, deserialize_with = "text")]
    pub variables: String,
}

impl Body {
    pub fn raw(text: String, language: &str) -> Self {
        let mut body = Self { mode: "raw".into(), raw: text, ..Self::default() };
        body.set_language(language);
        body
    }
    /// The body mode, or "none" when nothing is sent.
    pub fn mode(&self) -> &str {
        if self.disabled || self.mode.is_empty() { "none" } else { &self.mode }
    }
    pub fn set_mode(&mut self, mode: &str) {
        self.disabled = mode == "none";
        if !self.disabled {
            self.mode = mode.into();
        }
    }
    pub fn language(&self) -> &str {
        self.options["raw"]["language"].as_str().unwrap_or("text")
    }
    pub fn set_language(&mut self, language: &str) {
        if !self.options.is_object() {
            self.options = json!({});
        }
        self.options["raw"] = json!({ "language": language });
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Auth {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(flatten)]
    params: Extra,
}

impl Auth {
    pub fn new(kind: &str) -> Self {
        Self { kind: kind.into(), params: Extra::new() }
    }

    /// Reads a setting of the current auth type (v2.1 stores a list, v2.0 an object).
    pub fn get(&self, name: &str) -> String {
        let value = match self.params.get(&self.kind) {
            Some(Value::Array(list)) => list.iter().find(|p| p["key"] == name).map(|p| &p["value"]),
            Some(Value::Object(map)) => map.get(name),
            _ => None,
        };
        value.map(to_text).unwrap_or_default()
    }

    pub fn set(&mut self, name: &str, value: &str) {
        let slot = self.params.entry(self.kind.clone()).or_insert_with(|| json!([]));
        if let Value::Object(map) = slot {
            *slot = map.iter().map(|(k, v)| json!({ "key": k, "value": v, "type": "string" })).collect();
        }
        let Value::Array(list) = slot else { return };
        match list.iter_mut().find(|p| p["key"] == name) {
            Some(param) => param["value"] = value.into(),
            None => list.push(json!({ "key": name, "value": value, "type": "string" })),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Event {
    pub listen: String,
    #[serde(default)]
    pub script: Script,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Script {
    #[serde(default, with = "lines")]
    pub exec: String,
    #[serde(flatten)]
    pub extra: Extra,
}

pub fn script<'a>(events: &'a [Event], listen: &str) -> &'a str {
    events.iter().find(|e| e.listen == listen && !e.disabled).map_or("", |e| &e.script.exec)
}

pub fn script_mut<'a>(events: &'a mut Vec<Event>, listen: &str) -> &'a mut String {
    let at = events.iter().position(|e| e.listen == listen && !e.disabled).unwrap_or_else(|| {
        let extra = Extra::from_iter([("type".into(), "text/javascript".into())]);
        let script = Script { exec: String::new(), extra };
        events.push(Event { listen: listen.into(), script, disabled: false, extra: Extra::new() });
        events.len() - 1
    });
    &mut events[at].script.exec
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Env {
    #[serde(default)]
    pub name: String,
    #[serde(default, with = "enabled_rows")]
    pub values: Vec<Kv>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Env {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), values: vec![], extra: Extra::new() }
    }
}

/// Variable tables in lookup order.
#[derive(Clone, Default)]
pub struct Scopes {
    pub local: Vec<Kv>,
    pub env: Vec<Kv>,
    pub collection: Vec<Kv>,
    pub globals: Vec<Kv>,
}

impl Scopes {
    pub fn get(&self, name: &str) -> Option<&str> {
        [&self.local, &self.env, &self.collection, &self.globals]
            .into_iter()
            .find_map(|rows| rows.iter().rev().find(|kv| kv.active() && kv.key == name))
            .map(|kv| kv.value.as_str())
    }

    /// Replaces every `{{name}}`; unknown names stay as written.
    pub fn resolve(&self, text: &str) -> String {
        self.resolve_nested(text, 0)
    }

    fn resolve_nested(&self, text: &str, depth: u8) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find("{{") {
            let Some(len) = rest[open..].find("}}") else { break };
            let end = open + len;
            // Use the innermost braces, so `{{{x}}}` still finds `x`.
            let start = rest[..end].rfind("{{").unwrap_or(open);
            let name = rest[start + 2..end].trim();
            out.push_str(&rest[..start]);
            match self.get(name) {
                Some(value) if depth < 8 => out.push_str(&self.resolve_nested(value, depth + 1)),
                _ => match dynamic(name) {
                    Some(value) => out.push_str(&value),
                    None => out.push_str(&rest[start..end + 2]),
                },
            }
            rest = &rest[end + 2..];
        }
        out + rest
    }
}

/// Postman's generated variables such as `{{$guid}}`.
pub fn dynamic(name: &str) -> Option<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Some(match name {
        "$guid" | "$randomUUID" => {
            let version_and_variant = 0x4 << 76 | 0x2 << 62;
            let id = fastrand::u128(..) & !(0xf << 76 | 0x3 << 62) | version_and_variant;
            let hex = format!("{id:032x}");
            format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
        }
        "$timestamp" => now.as_secs().to_string(),
        "$isoTimestamp" => iso_time(now.as_millis() as u64),
        "$randomInt" => fastrand::u16(0..=1000).to_string(),
        "$randomBoolean" => fastrand::bool().to_string(),
        "$randomAlphaNumeric" => fastrand::alphanumeric().to_string(),
        "$randomEmail" => format!("user{}@example.com", fastrand::u32(..)),
        _ => return None,
    })
}

/// Days-to-date conversion from Howard Hinnant's `civil_from_days`.
fn iso_time(ms: u64) -> String {
    let (secs, days) = (ms / 1000, ms / 86_400_000 + 719_468);
    let day_of_era = days % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + days / 146_097 * 400 + u64::from(month <= 2);
    let (h, m, s, ms) = (secs / 3600 % 24, secs / 60 % 60, secs % 60, ms % 1000);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{ms:03}Z")
}

pub fn to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn text<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Value::deserialize(d).map(|v| if let Value::String(text) = v { text } else { to_text(&v) })
}

fn nullable<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Option::deserialize(d).map(Option::unwrap_or_default)
}

/// Headers are normally a list, but old exports use one "Name: value" string.
fn headers<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Kv>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Any {
        List(Vec<Kv>),
        Text(String),
    }
    Ok(match Option::deserialize(d)? {
        Some(Any::List(list)) => list,
        Some(Any::Text(text)) => {
            text.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| Kv::new(k.trim(), v.trim())).collect()
        }
        None => vec![],
    })
}

/// Scripts are edited as one string but stored as a list of lines.
mod lines {
    use super::*;
    pub fn serialize<S: Serializer>(text: &str, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(text.split('\n'))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        Ok(match Value::deserialize(d)? {
            Value::Array(lines) => lines.iter().map(to_text).collect::<Vec<_>>().join("\n"),
            other => to_text(&other),
        })
    }
}

/// Environments store `enabled` where everything else stores `disabled`.
mod enabled_rows {
    use super::*;
    pub fn serialize<S: Serializer>(rows: &[Kv], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(rows.iter().map(|kv| {
            let mut row = kv.clone();
            row.extra.insert("enabled".into(), (!kv.disabled).into());
            row.disabled = false;
            row
        }))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Kv>, D::Error> {
        let mut rows: Vec<Kv> = nullable(d)?;
        for row in &mut rows {
            row.disabled |= row.extra.remove("enabled") == Some(Value::Bool(false));
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_unknown_fields_and_shapes() {
        let source = json!({
            "info": { "name": "Shop", "schema": SCHEMA, "_postman_id": "abc" },
            "item": [{
                "name": "Orders",
                "item": [{
                    "name": "List", "protocolProfileBehavior": { "x": 1 },
                    "event": [{ "listen": "test", "script": { "exec": ["a", "b"], "type": "text/javascript" } }],
                    "request": {
                        "method": "GET", "header": [{ "key": "A", "value": "1", "description": "note" }],
                        "url": {
                            "raw": "https://api.x.com:8080/v1/:id?a=1", "protocol": "https", "host": ["api", "x", "com"],
                            "port": "8080", "path": ["v1", ":id"],
                            "query": [{ "key": "a", "value": "1" }, { "key": "b", "value": "2", "disabled": true }],
                            "variable": [{ "key": "id", "value": "7" }]
                        }
                    },
                    "response": [{ "name": "saved example" }]
                }]
            }]
        });
        let parsed: Collection = serde_json::from_value(source.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), source);
    }

    #[test]
    fn accepts_loose_shapes() {
        let c: Collection = serde_json::from_value(json!({
            "info": { "name": "x" }, "variable": null,
            "item": [
                { "name": "a", "request": "http://h/p?q=1" },
                { "name": "b", "request": { "url": { "host": ["h", "io"], "path": ["p"] }, "header": "A: 1\nB: 2", "body": null } }
            ]
        }))
        .unwrap();
        let (a, b) = (c.item[0].request.as_ref().unwrap(), c.item[1].request.as_ref().unwrap());
        assert_eq!((a.method.as_str(), a.url.query[0].value.as_str()), ("GET", "1"));
        assert_eq!((b.url.raw.as_str(), b.headers.len()), ("h.io/p", 2));
    }

    #[test]
    fn environment_enabled_flag_round_trips() {
        let source = json!({ "name": "dev", "values": [{ "key": "a", "value": "1", "enabled": false }] });
        let env: Env = serde_json::from_value(source.clone()).unwrap();
        assert!(env.values[0].disabled);
        assert_eq!(serde_json::to_value(&env).unwrap(), source);
    }

    #[test]
    fn url_and_query_table_stay_in_sync() {
        let mut url = Url::new("{{base}}/u/:id?a=1&b=2#top");
        assert_eq!((url.query.len(), url.variable[0].key.as_str()), (2, "id"));
        url.query[0].disabled = true;
        url.query_edited();
        assert_eq!(url.raw, "{{base}}/u/:id?b=2#top");
        url.raw = "{{base}}/u/:id?b=3".into();
        url.raw_edited();
        assert_eq!((url.query[0].value.as_str(), url.query[1].key.as_str()), ("3", "a"));
    }

    #[test]
    fn resolves_by_scope_nested_and_without_looping() {
        let vars = Scopes {
            env: vec![Kv::new("host", "{{name}}.io"), Kv::new("loop", "{{loop}}")],
            globals: vec![Kv::new("name", "g"), Kv::new("host", "no")],
            ..Scopes::default()
        };
        assert_eq!(vars.resolve("https://{{host}}/{{ name }}/{{missing}}"), "https://g.io/g/{{missing}}");
        assert_eq!(vars.resolve(r#"{"a":{"b":{{name}}}}"#), r#"{"a":{"b":g}}"#);
        assert_eq!(vars.resolve("{{loop}}"), "{{loop}}");
        assert_eq!(vars.resolve("{{$guid}}").len(), 36);
        assert_eq!(iso_time(1_709_210_096_007), "2024-02-29T12:34:56.007Z");
    }

    #[test]
    fn tree_edits() {
        let mut items = vec![Item::folder("f"), Item::request("r", Request::new("GET", ""))];
        let (folder, request) = (items[0].id, items[1].id);
        let moved = remove(&mut items, request).unwrap();
        items[0].item.as_mut().unwrap().push(moved);
        assert_eq!(path_to(&items, request), Some(vec![0, 0]));
        assert!(insert_after(&mut items, request, Item::folder("g")).is_none());
        assert_eq!(walk(&items, &[0, 1]).last().unwrap().name, "g");
        assert_ne!(find(&items, folder).unwrap().duplicate().item.unwrap()[0].id, request);
    }
}
