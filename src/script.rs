//! Runs one request end to end: pre-request scripts, sending, then test scripts.
use crate::http::{self, Prepared, Response};
use crate::model::{Auth, Kv, Request, Scopes, dynamic};
use rquickjs::{Context, Function, Runtime};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use ureq::Agent;

const TIME_LIMIT: Duration = Duration::from_secs(60);
const MEMORY_LIMIT: usize = 1 << 30;

/// Where a script lives ("Collection", "Folder", "Request") and its code.
pub type Source = (&'static str, String);

pub struct Job {
    pub agent: Agent,
    pub name: String,
    pub request: Request,
    pub auth: Option<Auth>,
    pub vars: Scopes,
    pub env_name: Option<String>,
    pub before: Vec<Source>,
    pub after: Vec<Source>,
    pub follow_redirects: bool,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Deserialize)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
}

/// A variable changed by a script: scope, key and new value (`None` removes it).
pub type Change = (String, String, Option<String>);

pub struct Outcome {
    pub response: Result<Response, String>,
    pub tests: Vec<TestResult>,
    pub logs: Vec<String>,
    pub changes: Vec<Change>,
}

pub fn run(mut job: Job) -> Outcome {
    let mut outcome = Outcome { response: Err(String::new()), tests: vec![], logs: vec![], changes: vec![] };
    outcome.response = exchange(&mut job, &mut outcome);
    if job.env_name.is_none() && outcome.changes.iter().any(|c| c.0 == "env") {
        outcome.logs.push("warning: no environment is selected, so environment variables were not saved".into());
    }
    outcome
}

fn exchange(job: &mut Job, outcome: &mut Outcome) -> Result<Response, String> {
    if !job.before.is_empty() {
        let request = serde_json::to_value(&job.request).map_err(|e| e.to_string())?;
        let scripts = std::mem::take(&mut job.before);
        let changed = execute(job, "prerequest", &scripts, request, None, outcome)?;
        // Like Postman, a broken pre-request script stops the request.
        if outcome.tests.iter().any(|t| !t.passed && t.name.ends_with(" script")) {
            return Err("The pre-request script failed. See the Tests tab.".into());
        }
        job.request = serde_json::from_value(changed).map_err(|e| format!("Pre-request script: {e}"))?;
    }
    let prepared = http::prepare(&job.request, job.auth.as_ref(), &job.vars)?;
    let response = http::send(&job.agent, &prepared, job.follow_redirects, &job.cancel)?;
    if !job.after.is_empty() {
        let scripts = std::mem::take(&mut job.after);
        let request = sent_request(&job.request, &prepared);
        // The response is worth showing even when its tests could not run.
        if let Err(error) = execute(job, "test", &scripts, request, Some(&response), outcome) {
            outcome.tests.push(TestResult { name: "Test script".into(), passed: false, error: Some(error) });
        }
    }
    Ok(response)
}

/// What test scripts see as `pm.request`: the values that were really sent.
fn sent_request(request: &Request, sent: &Prepared) -> Value {
    let headers: Vec<Kv> = sent.headers.iter().map(|(k, v)| Kv::new(k, v)).collect();
    json!({ "method": sent.method, "url": sent.url, "header": headers, "body": request.body })
}

fn execute(
    job: &mut Job,
    phase: &str,
    scripts: &[Source],
    request: Value,
    response: Option<&Response>,
    outcome: &mut Outcome,
) -> Result<Value, String> {
    let table = |rows: &[Kv]| -> Value {
        rows.iter().filter(|kv| kv.active()).map(|kv| (kv.key.clone(), Value::from(kv.value.as_str()))).collect()
    };
    let input = json!({
        "phase": phase,
        "name": job.name,
        "envName": job.env_name,
        "request": request,
        "response": response.map(describe),
        "scripts": scripts.iter().map(|(from, code)| json!({ "from": from, "code": code })).collect::<Vec<_>>(),
        "vars": {
            "local": table(&job.vars.local), "env": table(&job.vars.env),
            "collection": table(&job.vars.collection), "globals": table(&job.vars.globals),
        },
    });
    let body = response.map(|r| String::from_utf8_lossy(&r.body)).unwrap_or_default();
    let json = evaluate(job, &input.to_string(), &body).map_err(|e| format!("Script engine: {e}"))?;

    #[derive(Deserialize)]
    struct Output {
        tests: Vec<TestResult>,
        logs: Vec<String>,
        ops: Vec<Change>,
        request: Value,
    }
    let output: Output = serde_json::from_str(&json).map_err(|e| format!("Script engine: {e}"))?;
    for change in &output.ops {
        let rows = match change.0.as_str() {
            "local" => &mut job.vars.local,
            "env" => &mut job.vars.env,
            "collection" => &mut job.vars.collection,
            _ => &mut job.vars.globals,
        };
        apply(rows, change);
    }
    outcome.tests.extend(output.tests);
    outcome.logs.extend(output.logs);
    outcome.changes.extend(output.ops);
    Ok(output.request)
}

pub fn apply(rows: &mut Vec<Kv>, (_, key, value): &Change) {
    let Some(value) = value else { return rows.retain(|kv| kv.disabled || kv.key != *key) };
    match rows.iter_mut().rev().find(|kv| kv.active() && kv.key == *key) {
        Some(kv) => kv.value.clone_from(value),
        None => rows.push(Kv::new(key, value)),
    }
}

fn describe(r: &Response) -> Value {
    let time = r.time.as_millis() as u64;
    json!({ "code": r.status, "status": r.reason, "headers": r.headers, "time": time, "size": r.body.len() })
}

/// Runs the scripts in a fresh engine, which is freed again when this returns.
fn evaluate(job: &Job, input: &str, body: &str) -> rquickjs::Result<String> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    let deadline = Instant::now() + TIME_LIMIT;
    let cancel = job.cancel.clone();
    let stopped = move || Instant::now() > deadline || cancel.load(Ordering::Relaxed);
    runtime.set_interrupt_handler(Some(Box::new(stopped.clone())));

    let context = Context::full(&runtime)?;
    context.with(|ctx| {
        let globals = ctx.globals();
        globals.set("__in", input)?;
        globals.set("__body", body)?;
        globals.set("__dynamic", Function::new(ctx.clone(), |name: String| dynamic(&name))?)?;
        let sleep = |ms: f64| std::thread::sleep(Duration::from_secs_f64((ms / 1000.0).clamp(0.0, 10.0)));
        globals.set("__sleep", Function::new(ctx.clone(), sleep)?)?;
        let (agent, follow, cancel) = (job.agent.clone(), job.follow_redirects, job.cancel.clone());
        let send = move |request: String| send_from_script(&agent, follow, &cancel, &request);
        globals.set("__send", Function::new(ctx.clone(), send)?)?;

        // Errors here come from the time limit; `__finish` reports whatever did complete.
        let _ = ctx.eval::<(), _>(include_str!("sandbox.js"));
        // Settle promises, then run the next timer, until nothing is left.
        while !stopped() && (ctx.drain_jobs().is_err() || ctx.eval::<bool, _>("__tick()").unwrap_or(false)) {}
        Ok::<_, rquickjs::Error>(())
    })?;
    runtime.set_interrupt_handler(None);
    context.with(|ctx| ctx.eval("__finish()"))
}

/// `pm.sendRequest`. The script side has already replaced variables in the URL only.
fn send_from_script(agent: &Agent, follow: bool, cancel: &AtomicBool, request: &str) -> String {
    let result = serde_json::from_str::<Request>(request)
        .map_err(|e| e.to_string())
        .and_then(|r| http::prepare(&r, r.auth.as_ref(), &Scopes::default()))
        .and_then(|p| http::send(agent, &p, follow, cancel));
    match result {
        Err(e) => json!({ "error": e }),
        Ok(response) => {
            let mut reply = describe(&response);
            reply["body"] = String::from_utf8_lossy(&response.body).into();
            reply
        }
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Body;
    use crate::store::Settings;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};

    /// `/redirect` answers 307 to `/echo`; everything else echoes the request as JSON.
    fn serve(stream: TcpStream) -> Option<()> {
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut head = vec![];
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            if line.trim().is_empty() {
                break;
            }
            head.push(line.trim().to_string());
        }
        let length = head.iter().find_map(|l| l.to_lowercase().strip_prefix("content-length: ")?.parse().ok());
        let mut body = vec![0; length.unwrap_or(0)];
        reader.read_exact(&mut body).ok()?;
        let line = head.first()?.clone();
        let reply = json!({ "line": line, "headers": head[1..], "body": String::from_utf8_lossy(&body) }).to_string();
        let start = if line.contains("/redirect") { "307 Temporary Redirect\r\nLocation: /echo" } else { "200 OK" };
        let kind = "Content-Type: application/json\r\nConnection: close";
        write!(&stream, "HTTP/1.1 {start}\r\n{kind}\r\nContent-Length: {}\r\n\r\n{reply}", reply.len()).ok()
    }

    fn server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || listener.incoming().flatten().for_each(|s| { serve(s); }));
        url
    }

    fn job(request: Request, before: &str, after: &str) -> Job {
        let source = |code: &str| if code.is_empty() { vec![] } else { vec![("Request", code.to_string())] };
        let settings = Settings { timeout: 5, ..Settings::default() };
        Job {
            agent: http::agent(&settings),
            name: "r".into(),
            request,
            auth: None,
            vars: Scopes { env: vec![Kv::new("base", &server()), Kv::new("old", "1")], ..Scopes::default() },
            env_name: Some("dev".into()),
            before: source(before),
            after: source(after),
            follow_redirects: true,
            cancel: Arc::default(),
        }
    }

    fn failures(outcome: &Outcome) -> Vec<String> {
        let failed = outcome.tests.iter().filter(|t| !t.passed);
        failed.map(|t| format!("{}: {}", t.name, t.error.as_deref().unwrap_or_default())).collect()
    }

    #[test]
    fn full_flow_with_scripts() {
        let mut request = Request::new("POST", "{{base}}/echo?a=1");
        request.body = Some(Body::raw(r#"{"t":"{{token}}"}"#.into(), "json"));
        let before = r#"
            pm.environment.set("token", 42);
            pm.environment.unset("old");
            pm.variables.set("tmp", "x");
            pm.request.headers.add({ key: "X-Script", value: "{{tmp}}" });
            pm.request.url.query.add({ key: "b", value: "2" });
            console.log("hi", { a: 1 });"#;
        let after = r#"
            const data = pm.response.json();
            pm.test("status", () => pm.response.to.have.status(200));
            pm.test("sent", () => {
                pm.expect(data.line).to.equal("POST /echo?a=1&b=2 HTTP/1.1");
                pm.expect(JSON.parse(data.body)).to.deep.equal({ t: "42" });
                pm.expect(data.headers.join().toLowerCase()).to.include("x-script: x");
                pm.expect(pm.variables.get("tmp")).to.eql("x");
            });
            pm.test("wrong", () => pm.expect(1, "note").to.equal(2));
            pm.sendRequest(pm.variables.get("base") + "/echo?c", (err, res) => {
                pm.test("callback", () => { pm.expect(err).to.be.null; pm.expect(res).to.have.property("code", 200); });
            });
            const again = await pm.sendRequest({ url: "{{base}}/echo", method: "PUT", header: { A: "b" }, body: "x" });
            pm.test("await", () => pm.expect(again.json().body).to.equal("x"));
            setTimeout(() => pm.test("timer", (done) => done()), 5);"#;
        let outcome = run(job(request, before, after));
        assert_eq!(outcome.response.as_ref().map(|r| r.status), Ok(200));
        assert_eq!(failures(&outcome), ["wrong: note: expected 1 to equal 2"]);
        assert_eq!(outcome.tests.len(), 6);
        assert_eq!(outcome.logs, [r#"hi {"a":1}"#]);
        assert_eq!(outcome.changes[0], ("env".into(), "token".into(), Some("42".into())));
        assert_eq!(outcome.changes[1], ("env".into(), "old".into(), None));
    }

    #[test]
    fn redirect_replays_the_body() {
        let mut request = Request::new("POST", "{{base}}/redirect");
        request.body = Some(Body::raw("keep me".into(), "text"));
        let outcome = run(job(request, "", ""));
        let body = String::from_utf8(outcome.response.unwrap().body).unwrap();
        assert!(body.contains("POST /echo") && body.contains("keep me"), "{body}");
    }

    #[test]
    fn multipart_streams_a_file() {
        let path = std::env::temp_dir().join(format!("dak-{:x}.txt", fastrand::u64(..)));
        std::fs::write(&path, "file content").unwrap();
        let mut file = Kv { kind: Some("file".into()), src: path.to_str().into(), ..Kv::default() };
        file.key = "f".into();
        let mut request = Request::new("POST", "{{base}}/echo");
        request.body = Some(Body { mode: "formdata".into(), formdata: vec![Kv::new("n", "1"), file], ..Body::default() });
        let outcome = run(job(request, "", ""));
        std::fs::remove_file(path).unwrap();
        let body = String::from_utf8(outcome.response.unwrap().body).unwrap();
        assert!(body.contains("file content") && body.contains("name=\\\"n\\\""), "{body}");
    }

    #[test]
    fn assertions_agree_with_chai() {
        let after = r#"
            const ok = (name, fn) => pm.test(name, fn);
            const no = (name, fn) => pm.test("no " + name, () => {
                let threw = false;
                try { fn(); } catch { threw = true; }
                if (!threw) throw new Error("should have failed");
            });
            const e = pm.expect, user = { id: 1, tags: ["a", "b"], deep: { x: [{ y: 2 }] } };
            ok("types", () => { e([]).to.be.an("array").that.is.empty; e(null).to.be.a("null"); e(1).to.be.a("Number"); });
            ok("keys", () => { e(user).to.have.all.keys("id", "tags", "deep"); e(user).to.include.keys("id"); e(user).to.have.any.keys("id", "zz"); });
            no("keys", () => e(user).to.have.keys("id"));
            ok("nested", () => e(user).to.have.nested.property("deep.x[0].y", 2));
            ok("property chain", () => e(user).to.have.property("tags").that.includes("a").and.has.lengthOf(2));
            ok("length", () => { e("abc").to.have.length.above(2); e([1]).to.have.lengthOf.at.most(1); });
            no("length", () => e([]).to.have.length.above(0));
            ok("members", () => { e([1, 2]).to.have.members([2, 1]); e([1, 2, 3]).to.include.members([3]); });
            no("members", () => e([1, 2]).to.have.members([1]));
            ok("negation", () => { e(1).to.not.equal(2); e(user).not.to.have.property("zz"); e([1]).to.not.include(2); });
            no("negation", () => e(1).to.not.equal(1));
            ok("deep include", () => e([{ a: 1 }]).to.deep.include({ a: 1 }));
            no("shallow include", () => e([{ a: 1 }]).to.include({ a: 1 }));
            ok("misc", () => { e(5).to.be.within(1, 9); e("ab").to.match(/b$/); e(2).to.be.oneOf([1, 2]); e(() => { throw new Error("boom"); }).to.throw("boom"); });
            no("compare text", () => e("5").to.be.above(1));
            no("typo", () => e(1).to.be.okay);
            no("missing api", () => pm.vault);
            no("require", () => require("lodash"));
            ok("response", () => { pm.response.to.be.ok; pm.response.to.be.json; pm.response.to.have.header("content-type"); pm.response.to.have.jsonBody("line"); pm.response.to.not.have.status(404); });
            no("response", () => pm.response.to.be.notFound);
            ok("base64", () => { e(btoa("user:pass")).to.equal("dXNlcjpwYXNz"); e(atob("aGk=")).to.equal("hi"); });
            tests["legacy"] = responseCode.code === 200;"#;
        let outcome = run(job(Request::new("GET", "{{base}}/echo"), "", after));
        assert_eq!(failures(&outcome), [""; 0]);
        assert_eq!(outcome.tests.len(), 22);
    }

    #[test]
    fn broken_scripts_are_reported() {
        let outcome = run(job(Request::new("GET", "{{base}}/echo"), "let x = ;", ""));
        assert!(outcome.response.is_err());
        assert!(failures(&outcome)[0].starts_with("Request script: SyntaxError"));
        let outcome = run(job(Request::new("GET", "{{base}}/echo"), "", "pm.test('a', () => {}); nope();"));
        assert_eq!(failures(&outcome), ["Request script: ReferenceError: nope is not defined"]);
    }

    #[test]
    fn endless_script_can_be_cancelled() {
        let job = job(Request::new("GET", "{{base}}/echo"), "", "while (true) {}");
        let cancel = job.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            cancel.store(true, Ordering::Relaxed);
        });
        let outcome = run(job);
        assert!(outcome.response.is_ok());
        assert!(failures(&outcome)[0].contains("stopped before it completed"));
    }
}
