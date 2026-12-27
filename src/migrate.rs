//! Copies collections and environments out of an installed Postman, or from a Postman account.
//! Postman's files are only read. Records are recognised by their fields, because the
//! database layout differs between Postman versions.
use crate::indexeddb;
use crate::model::{Collection, Env, Kv, SCHEMA, to_text};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs};
use ureq::Agent;

type Record = Map<String, Value>;

/// Words that appear in the records we need; everything else is skipped early.
const WANTED: [&str; 4] = ["order", "method", "values", "item"];

/// Marks a collection of which this computer only had a part.
const INCOMPLETE: &str = " (incomplete)";

#[derive(Default)]
pub struct Found {
    pub collections: Vec<Collection>,
    pub envs: Vec<Env>,
    pub globals: Vec<Kv>,
    /// Why something could not be read.
    pub errors: Vec<String>,
}

impl Found {
    fn is_empty(&self) -> bool {
        self.collections.is_empty() && self.envs.is_empty() && self.globals.is_empty()
    }

    pub fn incomplete(&self) -> usize {
        self.collections.iter().filter(|c| c.info.name.ends_with(INCOMPLETE)).count()
    }
}

/// Postman's data folders on this computer. Only checks that they exist; nothing is opened.
pub fn locate() -> Vec<PathBuf> {
    let var = |name| env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let home = var("HOME").unwrap_or_default();
    let mut places = match env::consts::OS {
        "windows" => vec![var("APPDATA").unwrap_or_default().join("Postman")],
        "macos" => vec![home.join("Library/Application Support/Postman")],
        _ => vec![
            var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("Postman"),
            home.join("snap/postman/current/.config/Postman"),
            home.join(".var/app/com.getpostman.Postman/config/Postman"),
        ],
    };
    // Under WSL, Postman usually runs on the Windows side.
    if fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|name| name.to_lowercase().contains("microsoft")) {
        let users = fs::read_dir("/mnt/c/Users").into_iter().flatten().flatten();
        places.extend(users.map(|user| user.path().join("AppData/Roaming/Postman")));
    }
    let has_data = |dir: &PathBuf| ["Partitions", "IndexedDB"].iter().any(|name| dir.join(name).is_dir());
    places.retain(has_data);
    places
}

// ---- from this computer ----

pub fn from_disk(places: &[PathBuf]) -> Found {
    let mut records = Records::default();
    for database in places.iter().flat_map(|place| databases(place)) {
        if let Err(e) = indexeddb::read(&database, &WANTED, &mut |value| records.sort(value, "", 0)) {
            records.errors.push(format!("{}: {e}", database.display()));
        }
    }
    if records.collections.is_empty() && records.ready.is_empty() {
        // Some versions also wrote complete backups; the newest one is the best that is left.
        let backup = places.iter().filter_map(|place| newest_backup(place)).max();
        if let Some(Ok(value)) = backup.and_then(|path| fs::read(path).ok()).map(|data| serde_json::from_slice(&data)) {
            records.sort(value, "", 0);
        }
    }
    records.build()
}

/// Reads an exported file: a collection of any version, an environment, or a full data dump.
pub fn from_json(text: &[u8]) -> Result<Found, String> {
    let value = serde_json::from_slice(text).map_err(|e| format!("Not valid JSON: {e}"))?;
    let mut records = Records::default();
    records.sort(value, "", 0);
    let found = records.build();
    if !found.errors.is_empty() {
        return Err(found.errors.join("\n"));
    }
    if found.is_empty() {
        return Err("No Postman collection or environment found in this file.".into());
    }
    Ok(found)
}

/// Reads all files of an exported folder. Files that hold something else are skipped.
pub fn from_files(paths: &[PathBuf]) -> Found {
    let mut all = Found::default();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let value = fs::read(path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string()));
        let mut records = Records::default();
        match value {
            Ok(value) => records.sort(value, "", 0),
            Err(e) => records.errors.push(e),
        }
        let found = records.build();
        all.collections.extend(found.collections);
        all.envs.extend(found.envs);
        all.globals.extend(found.globals);
        all.errors.extend(found.errors.iter().map(|e| format!("{name}: {e}")));
    }
    all
}

/// Describes what is stored without showing any content, to find out why an import came up short.
pub fn report() -> String {
    let places = locate();
    let mut out = format!("Postman data folders: {places:?}\n");
    for database in places.iter().flat_map(|place| databases(place)) {
        let mut shapes = BTreeMap::<String, usize>::new();
        let result = indexeddb::read(&database, &WANTED, &mut |value| {
            let fields: Vec<&str> = value.as_object().into_iter().flat_map(|o| o.keys().map(String::as_str)).collect();
            *shapes.entry(fields.join(" ")).or_default() += 1;
        });
        out += &format!("\n{}: {result:?}\n", database.display());
        shapes.iter().for_each(|(fields, count)| out += &format!("  {count} x {fields}\n"));
    }
    let found = from_disk(&places);
    let (collections, envs) = (found.collections.len(), found.envs.len());
    out + &format!("\nReadable: {collections} collections ({} incomplete), {envs} environments\n", found.incomplete())
}

/// Each signed-in account has its own partition; older versions used one shared database.
fn databases(place: &Path) -> Vec<PathBuf> {
    let list = |dir: PathBuf| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    let partitions = list(place.join("Partitions")).chain([place.to_path_buf()]);
    let all = partitions.flat_map(|partition| list(partition.join("IndexedDB")));
    all.filter(|path| path.extension().is_some_and(|e| e == "leveldb")).collect()
}

/// Backup names contain their date, so the last name is the newest.
fn newest_backup(place: &Path) -> Option<PathBuf> {
    let is_backup = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with("backup-") && name.ends_with(".json")
    };
    fs::read_dir(place).ok()?.flatten().map(|entry| entry.path()).filter(is_backup).max()
}

/// Postman's internal records by id. Requests and folders are separate and point to their collection.
#[derive(Default)]
struct Records {
    collections: HashMap<String, Record>,
    folders: HashMap<String, Record>,
    requests: HashMap<String, Record>,
    envs: HashMap<String, Record>,
    /// Collections already in the export format.
    ready: Vec<Value>,
    errors: Vec<String>,
}

impl Records {
    /// `owner` is the collection that `value` was found in, if any.
    fn sort(&mut self, value: Value, owner: &str, depth: usize) {
        if depth > 5 {
            return;
        }
        let mut record = match value {
            Value::Object(record) => record,
            Value::Array(list) => return list.into_iter().for_each(|value| self.sort(value, owner, depth + 1)),
            _ => return,
        };
        let has = |key: &str| record.contains_key(key);
        let id = short_id(&text(&record, &["id"]));
        let owner = match short_id(&text(&record, &["collection", "collectionId", "collection_id"])) {
            found if found.is_empty() => owner.to_string(),
            found => found,
        };
        if record.get("info").is_some_and(Value::is_object) && has("item") {
            self.ready.push(record.into());
        } else if has("method") && has("url") && !id.is_empty() {
            // Without a collection it is a history entry or a saved response.
            if !owner.is_empty() {
                record.insert("collection".into(), owner.into());
                newer(&mut self.requests, id, record);
            }
        } else if has("order") && has("name") && !id.is_empty() {
            let inside = if owner.is_empty() { id.clone() } else { owner.clone() };
            for children in ["folders", "requests"].iter().filter_map(|key| record.remove(*key)) {
                self.sort(children, &inside, depth + 1);
            }
            newer(if owner.is_empty() { &mut self.collections } else { &mut self.folders }, id, record);
        } else if record.get("values").is_some_and(Value::is_array) && has("name") {
            // Hand-written exports may have no id.
            let id = if id.is_empty() { text(&record, &["name"]) } else { id };
            newer(&mut self.envs, id, record);
        } else {
            record.into_iter().for_each(|(_, value)| self.sort(value, &owner, depth + 1));
        }
    }

    fn build(mut self) -> Found {
        let mut found = Found { errors: std::mem::take(&mut self.errors), ..Found::default() };
        let mut ready = std::mem::take(&mut self.ready);
        let mut collections: Vec<(String, Record)> = std::mem::take(&mut self.collections).into_iter().collect();
        collections.sort_by_cached_key(|(_, record)| text(record, &["name"]).to_lowercase());
        for (id, record) in collections {
            let mut missing = false;
            let mut items = self.children(&record, &mut missing);
            // Requests that no folder lists, for example because the folder is not on this computer.
            let mut lost: Vec<String> =
                self.requests.iter().filter(|(_, r)| r["collection"] == id).map(|(id, _)| id.clone()).collect();
            lost.sort();
            items.extend(lost.iter().filter_map(|id| self.requests.remove(id)).map(request));
            let name = text(&record, &["name"]);
            let mut info = json!({ "name": name, "schema": SCHEMA, "_postman_id": id });
            if missing {
                // Without the id, a later import of the complete collection is not mistaken for this one.
                info = json!({ "name": name + INCOMPLETE, "schema": SCHEMA });
            }
            if let Some(description) = record.get("description").filter(|d| d.is_string()) {
                info["description"] = description.clone();
            }
            let mut collection = json!({ "info": info, "item": items, "variable": rows(record.get("variables")) });
            copy_settings(&record, &mut collection);
            ready.push(collection);
        }
        for value in ready {
            let name = to_text(&value["info"]["name"]);
            match serde_json::from_value(value) {
                Ok(collection) => found.collections.push(collection),
                Err(e) => found.errors.push(format!("Collection \"{name}\": {e}")),
            }
        }
        for (_, mut record) in self.envs {
            let globals = text(&record, &["_postman_variable_scope"]) == "globals";
            record.retain(|key, _| ["id", "name", "values"].contains(&key.as_str()));
            let name = text(&record, &["name"]);
            match serde_json::from_value::<Env>(record.into()) {
                Ok(env) if globals => found.globals.extend(env.values),
                Ok(env) => found.envs.push(env),
                Err(e) => found.errors.push(format!("Environment \"{name}\": {e}")),
            }
        }
        found.envs.sort_by_cached_key(|env| env.name.to_lowercase());
        found
    }

    /// The folders and requests listed in a collection or folder, in Postman's order.
    fn children(&mut self, parent: &Record, missing: &mut bool) -> Vec<Value> {
        let ids = |key: &str| parent.get(key).and_then(Value::as_array).into_iter().flatten();
        let mut items = vec![];
        for id in ids("folders_order").chain(ids("order")).map(|id| short_id(&to_text(id))) {
            if let Some(record) = self.requests.remove(&id) {
                items.push(request(record));
            } else if let Some(record) = self.folders.remove(&id) {
                let mut folder = json!({ "name": text(&record, &["name"]), "item": self.children(&record, missing) });
                copy_settings(&record, &mut folder);
                items.push(folder);
            } else {
                *missing = true;
            }
        }
        items
    }
}

/// Keeps the most recently updated copy. Dates are ISO text, which sorts by time.
fn newer(records: &mut HashMap<String, Record>, id: String, record: Record) {
    let date = |record: &Record| text(record, &["updatedAt", "lastModified"]);
    if records.get(&id).is_none_or(|old| date(old) <= date(&record)) {
        records.insert(id, record);
    }
}

/// Ids can carry an owner, as in "12345-<uuid>"; references do not always.
fn short_id(id: &str) -> String {
    const UUID: usize = 36;
    id.get(id.len().saturating_sub(UUID)..).unwrap_or(id).into()
}

/// The first of these fields that holds something.
fn text(record: &Record, keys: &[&str]) -> String {
    let values = keys.iter().filter_map(|key| record.get(*key)).filter(|v| v.is_string() || v.is_number());
    values.map(to_text).find(|text| !text.is_empty()).unwrap_or_default()
}

/// Auth and scripts, which are stored alike for collections, folders and requests.
fn copy_settings(record: &Record, item: &mut Value) {
    if let Some(auth) = record.get("auth").filter(|auth| auth["type"].is_string()) {
        let place = if item["request"].is_object() { &mut item["request"] } else { &mut *item };
        place["auth"] = auth.clone();
    }
    let mut events: Vec<Value> = record.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
    events.retain(|event| event["listen"].is_string());
    if events.is_empty() {
        for (listen, key) in [("prerequest", "preRequestScript"), ("test", "tests")] {
            let code = text(record, &[key]);
            if !code.is_empty() {
                events.push(json!({ "listen": listen, "script": { "exec": code } }));
            }
        }
    }
    item["event"] = events.into();
}

/// Rows use `enabled` internally and `disabled` in the export format.
fn rows(list: Option<&Value>) -> Vec<Value> {
    let rows = list.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object);
    rows.map(|row| {
        let mut row = row.clone();
        if row.remove("enabled") == Some(Value::Bool(false)) {
            row.insert("disabled".into(), true.into());
        }
        if row.get("type").is_some_and(|kind| kind == "file") && !row.contains_key("src") {
            let path = row.remove("value").unwrap_or_default();
            row.insert("src".into(), path);
        }
        row.into()
    })
    .collect()
}

fn request(record: Record) -> Value {
    let get = |key: &str| record.get(key).cloned().unwrap_or_default();
    let mode = text(&record, &["dataMode"]);
    let raw = text(&record, &["rawModeData"]);
    let data = rows(record.get("data"));
    let body = match mode.as_str() {
        "raw" => json!({ "mode": "raw", "raw": raw, "options": get("dataOptions") }),
        "params" if !data.is_empty() => json!({ "mode": "formdata", "formdata": data }),
        "urlencoded" => json!({ "mode": "urlencoded", "urlencoded": data }),
        "binary" => json!({ "mode": "file", "file": { "src": raw } }),
        "graphql" => json!({ "mode": "graphql", "graphql": get("graphqlModeData") }),
        _ => Value::Null,
    };
    let headers = match rows(record.get("headerData")) {
        list if list.is_empty() => get("headers"),
        list => list.into(),
    };
    let first_rows = |keys: [&str; 2]| keys.iter().map(|key| rows(record.get(*key))).find(|r| !r.is_empty());
    let url = json!({
        "raw": text(&record, &["url"]),
        "query": first_rows(["queryParams", "query"]),
        "variable": first_rows(["pathVariableData", "pathVariables"]),
    });
    let mut item = json!({
        "name": text(&record, &["name"]),
        "request": { "method": get("method"), "url": url, "header": headers, "body": body, "description": get("description") },
    });
    copy_settings(&record, &mut item);
    item
}

// ---- from a Postman account ----

/// Downloads everything the account can see, through Postman's public API.
pub fn from_account(agent: &Agent, server: &str, key: &str) -> Result<Found, String> {
    let get = |path: &str| -> Result<Vec<u8>, String> {
        loop {
            let reply = agent.get(format!("{server}{path}")).header("X-API-Key", key).call();
            let mut reply = reply.map_err(|e| e.to_string())?;
            match reply.status().as_u16() {
                200 => return reply.body_mut().with_config().limit(256 << 20).read_to_vec().map_err(|e| e.to_string()),
                401 => return Err("Postman did not accept this API key.".into()),
                // Postman allows 300 requests a minute.
                429 => {
                    let wait = reply.headers().get("RetryAfter").or_else(|| reply.headers().get("Retry-After"));
                    let seconds = wait.and_then(|w| w.to_str().ok()?.parse().ok()).unwrap_or(10);
                    std::thread::sleep(Duration::from_secs(seconds.clamp(1, 60)));
                }
                status => return Err(format!("Postman answered with status {status}.")),
            }
        }
    };
    let mut found = Found::default();
    for kind in ["collections", "environments"] {
        let mut ids = BTreeSet::new();
        loop {
            const PAGE: usize = 100;
            let page = get(&format!("/{kind}?limit={PAGE}&offset={}", ids.len()))?;
            let page: Value = serde_json::from_slice(&page).map_err(|e| format!("Unexpected answer: {e}"))?;
            let list = page[kind].as_array().map(Vec::as_slice).unwrap_or_default();
            let known = ids.len();
            ids.extend(list.iter().map(|entry| to_text(&entry["uid"])));
            // Also stops when the server ignores `offset` and sends the same page again.
            if list.len() < PAGE || ids.len() == known {
                break;
            }
        }
        for id in ids {
            let part = from_json(&get(&format!("/{kind}/{id}"))?).unwrap_or_else(|e| Found { errors: vec![e], ..Found::default() });
            found.collections.extend(part.collections);
            found.envs.extend(part.envs);
            found.errors.extend(part.errors);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &str = "11111111-1111-1111-1111-111111111111";
    const FOLDER: &str = "22222222-2222-2222-2222-222222222222";

    fn records(order: Value) -> Records {
        let mut records = Records::default();
        records.sort(
            json!([
                { "id": "c", "name": "Shop", "order": order, "folders_order": [FOLDER],
                  "auth": { "type": "bearer", "bearer": [{ "key": "token", "value": "{{t}}" }] },
                  "variables": [{ "key": "v", "value": "1", "enabled": false }] },
                { "id": FOLDER, "name": "Users", "collectionId": "c", "order": [format!("99-{REQUEST}")] },
                { "wrapper": { "id": format!("99-{REQUEST}"), "collectionId": "c", "name": "Add", "method": "POST",
                  "url": "{{h}}/u/:id?a=1", "headerData": [{ "key": "X", "value": "y" }],
                  "queryParams": [{ "key": "a", "value": "1" }, { "key": "b", "value": "2", "enabled": false }],
                  "pathVariableData": [{ "key": "id", "value": "7" }], "dataMode": "raw", "rawModeData": "{}",
                  "dataOptions": { "raw": { "language": "json" } }, "tests": "pm.test('x')", "updatedAt": "2026-01-02" } },
                { "id": REQUEST, "collectionId": "c", "name": "Old copy", "method": "GET", "url": "", "updatedAt": "2026-01-01" },
                { "id": "h", "method": "GET", "url": "history entry" },
                { "id": "e", "name": "Dev", "values": [{ "key": "h", "value": "x", "enabled": true }] }
            ]),
            "",
            0,
        );
        records
    }

    #[test]
    fn rebuilds_the_tree() {
        let found = records(json!([])).build();
        assert_eq!((found.collections.len(), found.envs.len(), found.incomplete()), (1, 1, 0));
        let got = serde_json::to_value(&found.collections[0]).unwrap();
        assert_eq!(got["variable"][0]["disabled"], true);
        assert_eq!(got["auth"]["bearer"][0]["value"], "{{t}}");
        let item = &got["item"][0]["item"][0];
        assert_eq!((&got["item"][0]["name"], &item["name"]), (&json!("Users"), &json!("Add")));
        assert_eq!(item["event"][0]["script"]["exec"], json!(["pm.test('x')"]));
        let request = &item["request"];
        assert_eq!((&request["method"], &request["body"]["raw"]), (&json!("POST"), &json!("{}")));
        assert_eq!((&request["url"]["query"][1]["disabled"], &request["url"]["variable"][0]["value"]), (&json!(true), &json!("7")));
        assert_eq!(request["header"][0]["key"], "X");
    }

    #[test]
    fn marks_collections_with_missing_parts() {
        let found = records(json!(["not on this computer"])).build();
        assert_eq!((found.incomplete(), found.collections[0].info.name.as_str()), (1, "Shop (incomplete)"));
    }

    #[test]
    fn reads_nested_backups() {
        let mut records = Records::default();
        let request = json!({ "id": "r", "name": "Ping", "method": "GET", "url": "h", "headers": "A: 1\n" });
        records.sort(json!({ "version": 1, "collections": [{ "id": "c", "name": "Old", "order": ["r"], "requests": [request] }] }), "", 0);
        let found = records.build();
        assert_eq!(found.collections[0].item[0].request.as_ref().unwrap().headers[0].key, "A");
    }

    #[test]
    fn downloads_every_page_and_waits_when_asked() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (count, stream) in listener.incoming().flatten().enumerate() {
                let lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let lines: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
                let path = lines[0].split(' ').nth(1).unwrap();
                let list = |ids: std::ops::Range<usize>| ids.map(|id| json!({ "uid": format!("9-{id:03}") })).collect::<Value>();
                let (status, body) = match path {
                    _ if !lines.iter().any(|l| l.eq_ignore_ascii_case("x-api-key: secret")) => ("401 No", json!({})),
                    _ if count == 1 => ("429 Slow\r\nRetryAfter: 1", json!({})),
                    "/collections?limit=100&offset=0" => ("200 OK", json!({ "collections": list(0..100) })),
                    "/collections?limit=100&offset=100" => ("200 OK", json!({ "collections": list(100..101) })),
                    "/environments?limit=100&offset=0" => ("200 OK", json!({ "environments": [{ "uid": "9-e" }] })),
                    "/environments/9-e" => ("200 OK", json!({ "environment": { "id": "e", "name": "Dev", "values": [] } })),
                    _ => ("200 OK", json!({ "collection": { "info": { "name": path }, "item": [] } })),
                };
                let (body, close) = (body.to_string(), "Connection: close");
                write!(&stream, "HTTP/1.1 {status}\r\n{close}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let agent = crate::http::agent(&Default::default());
        let found = from_account(&agent, &server, "secret").unwrap();
        assert_eq!((found.collections.len(), found.envs.len(), found.errors.len()), (101, 1, 0));
        assert_eq!(from_account(&agent, &server, "wrong").err().unwrap(), "Postman did not accept this API key.");
    }
}
