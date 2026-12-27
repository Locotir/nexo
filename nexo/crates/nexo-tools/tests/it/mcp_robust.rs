//! The MCP stdio client against misbehaving servers. Each toy server is a few lines of POSIX `sh`
//! (`read`, `printf`, `head`, `tr`) that answers by the method name it sees in the request line.
//! Unix only.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nexo_core::config::McpServerConfig;
use nexo_core::ToolContext;
use nexo_tools::mcp::McpClient;
use nexo_tools::mcp_hub::McpHub;
use serde_json::{json, Value};

const INIT_REPLY: &str = r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"toy"}}}\n' "$id""#;

/// A reply to the request `$id` whose result is `$1` (an sh word that expands to JSON).
fn ok_reply(result: &str) -> String {
    format!(r#"printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" {result}"#)
}

/// The usual tool list: two plain tools.
const LIST: &str = r#"'{"tools":[{"name":"t","inputSchema":{"type":"object"}}]}'"#;

/// A server. `pre` runs before the loop; `init` and `list` are sh commands answering `initialize`
/// and `tools/list` (`$id` is the request's id); `call` runs for each `tools/call` (`$l` is the
/// request line).
fn script(pre: &str, init: &str, list: &str, call: &str) -> String {
    format!(
        r#"{pre}
while IFS= read -r l; do
  id=$(printf '%s' "$l" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$l" in
    *'"method":"initialize"'*) {init} ;;
    *'"method":"tools/list"'*) {list} ;;
    *'"method":"tools/call"'*) {call} ;;
  esac
done
"#
    )
}

fn good_script(call: &str) -> String {
    script("", INIT_REPLY, &ok_reply(LIST), call)
}

fn cfg(script: String) -> McpServerConfig {
    McpServerConfig { command: "sh".into(), args: vec!["-c".into(), script], ..Default::default() }
}

fn ctx() -> ToolContext {
    ToolContext::new(std::env::temp_dir())
}

async fn call_tool(client: &McpClient, name: &str, args: Value) -> nexo_core::ToolOutput {
    let tools = client.tools();
    let t = tools.iter().find(|t| t.name().ends_with(&format!("__{name}"))).unwrap_or_else(|| panic!("tool {name}"));
    t.run(args, &ctx()).await
}

/// Whether the system still lists the process (a zombie too): /proc on Linux, `ps` elsewhere.
fn listed(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        return std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok();
    }
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|o| !o.stdout.iter().all(u8::is_ascii_whitespace))
}

/// Waits (up to 15 s) for the process to be gone; a zombie counts as still there.
async fn gone(pid: u32) -> bool {
    for _ in 0..300 {
        if !listed(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// A server that writes its pid to a file, then serves a plain handshake.
fn pid_server(dir: &Path, call: &str) -> (McpServerConfig, PathBuf) {
    let pidfile = dir.join("pid");
    let pre = format!("echo $$ > '{}'", pidfile.display());
    (cfg(script(&pre, INIT_REPLY, &ok_reply(LIST), call)), pidfile)
}

async fn read_pid(file: &Path) -> u32 {
    for _ in 0..200 {
        if let Ok(s) = std::fs::read_to_string(file) {
            if let Ok(p) = s.trim().parse() {
                return p;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no pid file");
}

// ---- 1 ----

#[tokio::test]
async fn failing_servers_are_named_and_the_others_work() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfgs = std::collections::BTreeMap::new();
    cfgs.insert("exits".to_string(), cfg("exit 3".into()));
    cfgs.insert(
        "missing".to_string(),
        McpServerConfig { command: "/nonexistent/nexo-no-such-server".into(), ..Default::default() },
    );
    cfgs.insert("fine".to_string(), cfg(good_script(&ok_reply(r#"'{"content":[{"type":"text","text":"hi"}]}'"#))));
    let hub = McpHub::start(&cfgs, &dir.path().join("auth.json"), None).await;
    let failures = hub.failures();
    let names: Vec<&str> = failures.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["exits", "missing"], "{failures:?}");
    assert!(failures[0].1.contains("exited") || failures[0].1.contains("closed the connection"), "{failures:?}");
    assert!(failures[1].1.contains("cannot start"), "{failures:?}");
    let tools = hub.tools();
    let t = tools.iter().find(|t| t.name() == "mcp__fine__t").expect("the good server's tool");
    assert_eq!(t.run(json!({}), &ctx()).await.content, "hi");
    hub.close().await;
}

#[tokio::test]
async fn a_server_that_does_not_start_is_told_with_its_own_words() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfgs = std::collections::BTreeMap::new();
    let key = r"echo starting >&2; printf '\033[31mError: TOY_KEY is not set\033[0m\nsee the manual\n' >&2; exit 3";
    cfgs.insert("key".to_string(), cfg(key.into()));
    cfgs.insert("mute".to_string(), cfg("exit 3".into()));
    cfgs.insert("plain".to_string(), cfg("for i in 1 2 3 4; do echo line $i >&2; done; exit 1".into()));
    let hub = McpHub::start(&cfgs, &dir.path().join("auth.json"), None).await;
    let why: Vec<String> = hub.failures().into_iter().map(|(_, w)| w).collect();
    assert!(why[0].ends_with(". It said: Error: TOY_KEY is not set; see the manual"), "{why:?}");
    assert!(!why[1].contains("It said"), "{why:?}");
    assert!(why[2].ends_with(". It said: line 2; line 3; line 4"), "{why:?}");
    hub.close().await;
}

#[tokio::test]
async fn what_a_server_says_is_shown_without_its_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let edge = |word: &str| format!("echo '-----{word} PRIVATE KEY-----' >&2");
    let mut cfgs = std::collections::BTreeMap::new();
    let block = format!("{}; echo toykey1 >&2; echo toykey2 >&2; {}", edge("BEGIN"), edge("END"));
    cfgs.insert("block".to_string(), cfg(format!("echo DB_PASS=toykey0 >&2; {block}; exit 1")));
    // the cut at 300 characters falls inside the value
    let long = format!("Error: {} token=\"toykey3{}\"", "x".repeat(270), "y".repeat(60));
    cfgs.insert("cut".to_string(), cfg(format!("echo '{long}' >&2; exit 1")));
    // more than is kept lies between the begin of the block and its end
    let body = "i=0; while [ $i -lt 400 ]; do echo toykey4-toykey4-toykey4-toykey4 >&2; i=$((i+1)); done";
    cfgs.insert("half".to_string(), cfg(format!("{}; {body}; {}; echo bye >&2; exit 1", edge("BEGIN"), edge("END"))));
    // one line longer than what is kept
    let line = "printf DB_PASS= >&2; i=0; while [ $i -lt 2000 ]; do printf toykey5 >&2; i=$((i+1)); done; echo >&2";
    cfgs.insert("long".to_string(), cfg(format!("{line}; echo bye >&2; exit 1")));
    let hub = McpHub::start(&cfgs, &dir.path().join("auth.json"), None).await;
    let why: Vec<String> = hub.failures().into_iter().map(|(_, w)| w).collect();
    assert!(why.len() == 4 && why.iter().all(|w| w.contains("It said: ") && !w.contains("toykey")), "{why:?}");
    assert!(why[0].ends_with(". It said: DB_PASS=[redacted]; [redacted key block]"), "{why:?}");
    assert!(why[2..].iter().all(|w| w.ends_with(". It said: bye")), "{why:?}");
    hub.close().await;
}

#[tokio::test]
async fn a_server_that_writes_a_lot_of_errors_still_works() {
    let noise = "head -c 300000 /dev/zero | tr '\\0' x >&2";
    let reply = ok_reply(r#"'{"content":[{"type":"text","text":"hi"}]}'"#);
    let c = cfg(script(noise, INIT_REPLY, &ok_reply(LIST), &format!("{noise}; {reply}")));
    let client = tokio::time::timeout(Duration::from_secs(20), McpClient::connect("loud", &c)).await;
    let client = client.expect("it waits on its error output").unwrap();
    assert_eq!(call_tool(&client, "t", json!({})).await.content, "hi");
    client.close().await;
}

// ---- 2 ----

#[tokio::test]
async fn an_unanswered_initialize_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "");
    // never answers anything
    let c =
        McpServerConfig { args: vec!["-c".into(), format!("echo $$ > '{}'; read l; read l", pidfile.display())], ..c };
    let t0 = Instant::now();
    let e = match McpClient::connect("silent", &c).await {
        Ok(_) => panic!("connected"),
        Err(e) => e.to_string(),
    };
    assert!(e.contains("initialize timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(50), "bounded by 30 s, took {:?}", t0.elapsed());
    assert!(gone(read_pid(&pidfile).await).await, "the silent server is killed");
}

#[tokio::test]
async fn an_unanswered_tools_list_times_out() {
    let s = script("", INIT_REPLY, "read l", "");
    let t0 = Instant::now();
    let e = match McpClient::connect("nolist", &cfg(s)).await {
        Ok(_) => panic!("connected"),
        Err(e) => e.to_string(),
    };
    assert!(e.contains("tools/list") && e.contains("timed out"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(50), "bounded by 30 s, took {:?}", t0.elapsed());
}

// ---- 3 and 4 ----

#[tokio::test]
async fn noise_on_stdout_is_skipped_and_replies_reach_the_right_caller() {
    let noise = r#"printf 'Server v1.0 starting\n\n   \n{"hello":1}\n[1,2]\n"text"\n{"jsonrpc":"2.0","id":999,"result":{}}\n{"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info"}}\n'"#;
    // the first call is held; the second is answered first, then the first
    let call = format!(
        r#"{noise}
        who=$(printf '%s' "$l" | sed 's/.*"who":"\([^"]*\)".*/\1/')
        if [ -z "$held" ]; then held=$id; heldwho=$who; else
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"got %s"}}]}}}}\n' "$id" "$who"
          printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"got %s"}}]}}}}\n' "$held" "$heldwho"
          held=
        fi"#
    );
    let s = script(noise, INIT_REPLY, &ok_reply(LIST), &call);
    let client = McpClient::connect("noisy", &cfg(s)).await.expect("noise before the handshake is skipped");
    let (a, b) = tokio::join!(call_tool(&client, "t", json!({"who": "alice"})), async {
        // the second caller comes a moment later so that the order of arrival is known
        tokio::time::sleep(Duration::from_millis(300)).await;
        call_tool(&client, "t", json!({"who": "bob"})).await
    });
    assert_eq!((a.content.as_str(), b.content.as_str()), ("got alice", "got bob"), "{a:?} {b:?}");
    client.close().await;
}

// ---- 5 ----

#[tokio::test]
async fn odd_results_become_short_clear_text() {
    let call = r#"case "$l" in
      *'"name":"iserr"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"disk full"}],"isError":true}}\n' "$id" ;;
      *'"name":"rpcerr"'*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"boom"}}\n' "$id" ;;
      *'"name":"image"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"image","data":"AAAA","mimeType":"image/png"}]}}\n' "$id" ;;
      *'"name":"empty"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[]}}\n' "$id" ;;
      *'"name":"bare"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    esac"#;
    let list = r#"'{"tools":[{"name":"iserr"},{"name":"rpcerr"},{"name":"image"},{"name":"empty"},{"name":"bare"}]}'"#;
    let s = script("", INIT_REPLY, &ok_reply(list), call);
    let client = McpClient::connect("odd", &cfg(s)).await.expect("connect");
    let o = call_tool(&client, "iserr", json!({})).await;
    assert!(o.is_error && o.content == "disk full", "{o:?}");
    let o = call_tool(&client, "rpcerr", json!({})).await;
    assert!(o.is_error && o.content.contains("boom") && o.content.contains("odd:rpcerr"), "{o:?}");
    let o = call_tool(&client, "image", json!({})).await;
    assert!(!o.is_error && o.content == "[image, not shown: not a PNG, JPEG, GIF or WebP]", "{o:?}");
    assert!(o.images.is_empty());
    for n in ["empty", "bare"] {
        let o = call_tool(&client, n, json!({})).await;
        assert!(!o.is_error && o.content == "(no content)", "{n}: {o:?}");
    }
    client.close().await;
}

/// A PNG of `side` x 1 px as far as its header goes, which is all that is read of it.
fn png(side: u32) -> String {
    use base64::Engine;
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    b.extend(side.to_be_bytes());
    b.extend(1u32.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(b)
}

#[tokio::test]
async fn a_picture_reaches_a_model_that_sees_and_is_a_word_for_one_that_does_not() {
    // the type the server gives is wrong: the bytes decide
    let part = |data: &str| json!({"type": "image", "data": data, "mimeType": "image/jpeg"});
    let shown = json!([{"type": "text", "text": "the page"}, part(&png(40)), part(&png(4000))]);
    let many = Value::Array((0..22).map(|_| part(&png(40))).collect());
    let reply = |content: &Value| ok_reply(&format!("'{}'", json!({"content": content})));
    let failed = json!({"content": [{"type": "text", "text": "no such button"}, part(&png(40))], "isError": true});
    let failed = ok_reply(&format!("'{failed}'"));
    let call =
        format!(r#"case "$l" in *many*) {} ;; *failed*) {failed} ;; *) {} ;; esac"#, reply(&many), reply(&shown));
    let list = r#"'{"tools":[{"name":"shot"},{"name":"many"},{"name":"failed"}]}'"#;
    let client =
        McpClient::connect("eyes", &cfg(script("", INIT_REPLY, &ok_reply(list), &call))).await.expect("connect");
    let o = call_tool(&client, "shot", json!({})).await;
    let want =
        "the page\n[image: PNG of 40x1 px, 24 bytes]\n[image, not shown: PNG of 4000x1 px, 24 bytes is too large \
                (at most 5 MB and 2000 px on the long side)]";
    assert_eq!(o.content, want);
    let data = nexo_core::message::ImageSource::Base64 { media_type: "image/png".into(), data: png(40).into() };
    assert_eq!(o.images, [data]);
    let o = call_tool(&client, "many", json!({})).await;
    assert_eq!(o.images.len(), 20);
    assert!(o.content.ends_with("[image, not shown: only the first 20 are]"), "{}", o.content);
    // a failed result with a picture in it is a request Claude's API refuses
    let o = call_tool(&client, "failed", json!({})).await;
    assert!(o.is_error && o.images.is_empty() && o.content.contains("no such button"), "{o:?}");
    assert!(o.content.contains("[image]"), "{}", o.content);

    let tools = client.tools();
    let shot = tools.iter().find(|t| t.name().ends_with("__shot")).unwrap();
    let blind = ToolContext { vision: false, ..ctx() };
    let o = shot.run(json!({}), &blind).await;
    assert_eq!(o.content, "the page\n[image]\n[image]");
    assert!(o.images.is_empty());
    client.close().await;
}

// ---- 6 ----

fn big_call(bytes: usize, lines: bool) -> String {
    // `lines`: 5 MB as many 1 KiB lines of text joined by escaped newlines; else one long run
    let body = if lines {
        format!(r#"head -c {bytes} /dev/zero | tr '\0' 'x' | fold -w 1023 | sed 's/$/\\n/' | tr -d '\n'"#)
    } else {
        format!(r#"head -c {bytes} /dev/zero | tr '\0' 'x'"#)
    };
    format!(
        r#"printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"' "$id"; {body}; printf '"}}]}}}}\n'"#
    )
}

#[tokio::test]
async fn a_huge_result_is_capped_before_it_reaches_the_model() {
    let cases = [(5_000_000, true), (10_000_000, false)];
    for (bytes, lines) in cases {
        let client = McpClient::connect("big", &cfg(good_script(&big_call(bytes, lines)))).await.expect("connect");
        let t0 = Instant::now();
        let o =
            tokio::time::timeout(Duration::from_secs(50), call_tool(&client, "t", json!({}))).await.expect("no hang");
        assert!(!o.is_error);
        let n = o.content.chars().count();
        assert!(n < 40_000, "{bytes} bytes (lines: {lines}) came back as {n} characters");
        assert!(o.content.contains("omitted"), "the cut is marked");
        assert!(t0.elapsed() < Duration::from_secs(50));
        client.close().await;
    }
}

// ---- 7 ----

#[tokio::test]
async fn a_server_that_dies_mid_call_fails_fast_and_stays_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "exit 1");
    let client = McpClient::connect("mortal", &c).await.expect("connect");
    let pid = read_pid(&pidfile).await;
    let t0 = Instant::now();
    let o = call_tool(&client, "t", json!({})).await;
    assert!(o.is_error && o.content.contains("mortal:t"), "{o:?}");
    assert!(t0.elapsed() < Duration::from_secs(10), "no wait for the 60 s timeout: {:?}", t0.elapsed());
    let t0 = Instant::now();
    let o = call_tool(&client, "t", json!({})).await;
    assert!(o.is_error, "{o:?}");
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    client.close().await;
    assert!(gone(pid).await, "the dead server is reaped");
}

#[tokio::test]
async fn a_server_that_closes_stdout_but_lives_fails_fast() {
    // after the handshake it closes its stdout and goes on reading: a request written later
    // must not wait for the call timeout
    let call = "exec 1>&-";
    let client = McpClient::connect("mute", &cfg(good_script(call))).await.expect("connect");
    let o = call_tool(&client, "t", json!({})).await;
    assert!(o.is_error, "{o:?}");
    let t0 = Instant::now();
    let o = tokio::time::timeout(Duration::from_secs(20), call_tool(&client, "t", json!({})))
        .await
        .expect("a call after the server's stdout closed must not hang");
    assert!(o.is_error, "{o:?}");
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    client.close().await;
}

// ---- 8 ----

#[tokio::test]
async fn a_noisy_stderr_never_blocks_the_server() {
    let pre = r#"head -c 1000000 /dev/zero | tr '\0' 'e' >&2"#;
    let call = format!(r#"{pre}; {}"#, ok_reply(r#"'{"content":[{"type":"text","text":"done"}]}'"#));
    let s = script(pre, INIT_REPLY, &ok_reply(LIST), &call);
    let client = tokio::time::timeout(Duration::from_secs(30), McpClient::connect("noisy", &cfg(s)))
        .await
        .expect("no hang")
        .expect("connect");
    let o = tokio::time::timeout(Duration::from_secs(30), call_tool(&client, "t", json!({}))).await.expect("no hang");
    assert_eq!(o.content, "done");
    client.close().await;
}

// ---- 9 ----

fn valid_api_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

#[tokio::test]
async fn tool_names_are_valid_for_provider_apis() {
    let long = "a".repeat(200);
    let list = format!(
        r#"'{{"tools":[{{"name":"dup"}},{{"name":"dup"}},{{"name":"has space"}},{{"name":"{long}"}},{{"name":"{long}b"}},{{"name":"dots.and/slash"}},{{"name":"nullschema","inputSchema":null}},{{"name":"noschema"}}]}}'"#
    );
    // the call answers with the name it was asked for
    let call = r#"n=$(printf '%s' "$l" | sed 's/.*"params":{.*"name":"\([^"]*\)".*/\1/'); printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}]}}\n' "$id" "$n""#;
    let s = script("", INIT_REPLY, &ok_reply(&list), call);
    let client = McpClient::connect("weird", &cfg(s)).await.expect("connect");
    let tools = client.tools();
    let mut seen = std::collections::HashSet::new();
    for t in &tools {
        let spec = t.spec();
        assert!(valid_api_name(&spec.name), "invalid name {:?}", spec.name);
        assert!(seen.insert(spec.name.clone()), "duplicate name {:?}", spec.name);
        assert!(spec.parameters.is_object(), "{}: parameters {:?}", spec.name, spec.parameters);
    }
    assert!(tools.len() >= 6, "the odd tools are kept, renamed: {}", tools.len());
    // a renamed tool still calls the server's real name
    let t = tools.iter().find(|t| t.name().contains("has_space")).expect("renamed `has space`");
    assert_eq!(t.run(json!({}), &ctx()).await.content, "has space");
    client.close().await;
}

// ---- 10 ----

#[tokio::test]
async fn the_child_is_gone_when_the_client_or_hub_ends() {
    // closed
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "");
    let client = McpClient::connect("a", &c).await.expect("connect");
    let pid = read_pid(&pidfile).await;
    client.close().await;
    assert!(gone(pid).await, "close() leaves no process");

    // dropped without close
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "");
    let client = McpClient::connect("b", &c).await.expect("connect");
    let pid = read_pid(&pidfile).await;
    drop(client);
    assert!(gone(pid).await, "dropping the client leaves no process");

    // the hub
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "");
    let mut cfgs = std::collections::BTreeMap::new();
    cfgs.insert("h".to_string(), c);
    let hub = McpHub::start(&cfgs, &dir.path().join("auth.json"), None).await;
    let pid = read_pid(&pidfile).await;
    hub.close().await;
    assert!(gone(pid).await, "hub.close() leaves no process");
    let dir = tempfile::tempdir().unwrap();
    let (c, pidfile) = pid_server(dir.path(), "");
    let mut cfgs = std::collections::BTreeMap::new();
    cfgs.insert("h".to_string(), c);
    let hub = McpHub::start(&cfgs, &dir.path().join("auth.json"), None).await;
    let pid = read_pid(&pidfile).await;
    drop(hub);
    assert!(gone(pid).await, "dropping the hub leaves no process");
}

// ---- the hub in the background ----

#[tokio::test]
async fn a_hub_started_in_the_background_returns_at_once_and_each_server_joins_when_it_answers() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfgs = std::collections::BTreeMap::new();
    cfgs.insert("slow".to_string(), cfg(script("", &format!("sleep 2; {INIT_REPLY}"), &ok_reply(LIST), "")));
    cfgs.insert("fast".to_string(), cfg(good_script("")));
    let t0 = Instant::now();
    let hub = McpHub::start_in_background(&cfgs, &dir.path().join("auth.json"), None);
    assert!(t0.elapsed() < Duration::from_millis(500), "the start did not wait for the servers");
    assert!(hub.tools().is_empty() && hub.generation() == 0, "nothing has answered yet");
    // the quick one joins while the slow one is still starting
    let mut rx = hub.watch();
    while hub.tools().is_empty() {
        tokio::time::timeout(Duration::from_secs(10), rx.changed()).await.expect("the fast server joins").unwrap();
    }
    assert!(t0.elapsed() < Duration::from_millis(1900), "the fast server did not wait for the slow one");
    let names = |hub: &std::sync::Arc<McpHub>| hub.tools().iter().map(|t| t.name().to_string()).collect::<Vec<_>>();
    assert_eq!(names(&hub), vec!["mcp__fast__t"]);
    // `ready` is the wait for the rest, which the first request makes
    hub.ready().await;
    assert!(t0.elapsed() >= Duration::from_secs(2), "ready waited for the slow server");
    assert_eq!(names(&hub), vec!["mcp__fast__t", "mcp__slow__t"]);
    hub.ready().await;
    hub.close().await;
}

// ---- 10 ----

#[tokio::test]
async fn a_flood_of_server_pings_does_not_stop_the_reader_from_reading_answers() {
    // After the handshake the server stops reading its stdin and writes 5000 pings, then the
    // answer to `tools/list`. The client's replies fill the stdin pipe; if the reader waited for
    // them it would never get to the answer, and the server would wait for the reader.
    let flood = r#"yes '{"jsonrpc":"2.0","id":7,"method":"ping"}' | head -n 5000"#;
    let s = format!(
        r#"read l; id=1; {INIT_REPLY}
read l; read l
{flood}
id=2; {list}
sleep 60
"#,
        list = ok_reply(LIST)
    );
    let client = tokio::time::timeout(Duration::from_secs(15), McpClient::connect("pinger", &cfg(s)))
        .await
        .expect("the answer behind the pings is read")
        .expect("connect");
    assert_eq!(client.defs().len(), 1);
    client.close().await;
}
