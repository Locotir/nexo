//! A small ACP client for the official Antigravity CLI. The agent and login stay in agy.

use std::io::{self, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(clap::Args, Debug)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand, Debug)]
enum Action {
    /// Sign in with Google using the official Antigravity login.
    Login,
    /// List models offered by Antigravity for this session.
    Models,
    /// Send one prompt in this directory. Permission requests are declined.
    Prompt {
        /// Model ID from `nexo antigravity models`.
        #[arg(long)]
        model: Option<String>,
        text: String,
    },
}

pub async fn run(cwd: &Path, args: &Args) -> Result<i32> {
    if nexo_core::managed::load()?.is_some() {
        bail!("Antigravity cannot enforce nexo's managed policy.");
    }
    let mut command = agy(cwd);
    let missing = |err: io::Error| {
        if err.kind() == io::ErrorKind::NotFound {
            anyhow::anyhow!(
                "Install the official Antigravity CLI from https://antigravity.google/download and put agy on PATH."
            )
        } else {
            anyhow::Error::new(err).context("Could not start agy")
        }
    };
    if matches!(args.action, Action::Login) {
        if !std::io::IsTerminal::is_terminal(&io::stdin()) {
            bail!("Run nexo antigravity login in an interactive terminal.");
        }
        let status = command.arg("--login").spawn().map_err(missing)?.wait().await?;
        return Ok(status.code().unwrap_or(1));
    }
    let mut child = command
        .arg("--sandbox")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(missing)?;
    let input = child.stdin.take().context("Missing Antigravity stdin")?;
    let output = child.stdout.take().context("Missing Antigravity stdout")?;
    let mut client = Client { input, output: BufReader::new(output), next_id: 0 };
    let (session, info) = tokio::time::timeout(Duration::from_secs(30), client.session(cwd))
        .await
        .context("Antigravity did not start a session in time")??;
    match &args.action {
        Action::Models => {
            let option = model_option(&info).context("Antigravity did not expose a model picker; update agy")?;
            for model in model_ids(option) {
                println!("{}", terminal_text(model));
            }
        }
        Action::Prompt { model, text } => {
            if let Some(model) = model {
                tokio::time::timeout(Duration::from_secs(30), client.set_model(&session, &info, model))
                    .await
                    .context("Antigravity did not set the model in time")??;
            }
            let mut printed = false;
            let reply = tokio::time::timeout(
                Duration::from_secs(300),
                client.call(
                    "session/prompt",
                    json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]}),
                    |params| {
                        if let Some(text) = message_chunk(&params, &session) {
                            print!("{}", terminal_text(text));
                            io::stdout().flush()?;
                            printed = true;
                        }
                        Ok(())
                    },
                ),
            )
            .await;
            if printed {
                println!();
            }
            let reply = reply.context("Antigravity did not finish the prompt in time")??;
            if reply["stopReason"] != "end_turn" {
                bail!(
                    "Antigravity did not complete the turn ({}).",
                    terminal_text(reply["stopReason"].as_str().unwrap_or("missing stop reason"))
                );
            }
        }
        Action::Login => unreachable!(),
    }
    Ok(0)
}

fn agy(cwd: &Path) -> Command {
    // Preserve the desktop session for Google's login without forwarding provider keys.
    const ENV: &[&str] = &[
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "LANG",
        "LC_ALL",
        "TERM",
        "COLORTERM",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "DBUS_SESSION_BUS_ADDRESS",
        "XAUTHORITY",
        "TMPDIR",
        "TMP",
        "TEMP",
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
    ];
    let mut command = Command::new("agy");
    command.arg("acp").current_dir(cwd).env_clear().kill_on_drop(true);
    command.envs(ENV.iter().filter_map(|&key| std::env::var_os(key).map(|value| (key, value))));
    command
}

fn terminal_text(text: &str) -> String {
    text.chars().filter(|&ch| !ch.is_control() || matches!(ch, '\n' | '\t')).collect()
}

fn message_chunk<'a>(params: &'a Value, session: &str) -> Option<&'a str> {
    let update = &params["update"];
    (params["sessionId"] == session
        && update["sessionUpdate"] == "agent_message_chunk"
        && update["content"]["type"] == "text")
        .then(|| update["content"]["text"].as_str())
        .flatten()
}

fn model_option(info: &Value) -> Option<&Value> {
    let options = info["configOptions"].as_array()?;
    options.iter().filter(|opt| opt["type"] == "select").find(|opt| opt["category"] == "model").or_else(|| {
        options.iter().find(|opt| opt["type"] == "select" && opt["category"].is_null() && opt["id"] == "model")
    })
}

fn model_ids(option: &Value) -> Vec<&str> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|opt| opt["options"].as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(opt)))
        .filter_map(|opt| opt["value"].as_str())
        .collect()
}

struct Client<R, W> {
    input: W,
    output: R,
    next_id: u64,
}

impl<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin> Client<R, W> {
    async fn session(&mut self, cwd: &Path) -> Result<(String, Value)> {
        let info = self.call("initialize", json!({"protocolVersion": 1, "clientCapabilities": {}}), |_| Ok(())).await?;
        if info["protocolVersion"] != 1 {
            bail!("agy did not negotiate ACP version 1.");
        }
        let info = self.call("session/new", json!({"cwd": cwd, "mcpServers": []}), |_| Ok(())).await?;
        let session =
            info["sessionId"].as_str().filter(|id| !id.is_empty()).context("Antigravity returned no session ID")?;
        Ok((session.to_owned(), info))
    }

    async fn set_model(&mut self, session: &str, info: &Value, model: &str) -> Result<()> {
        let option = model_option(info).context("Antigravity did not expose a model picker; update agy")?;
        if !model_ids(option).contains(&model) {
            bail!("Model unavailable in Antigravity. Run nexo antigravity models.");
        }
        if option["currentValue"] != model {
            let config_id = option["id"].as_str().context("Antigravity returned a model picker without an ID")?;
            let reply = self
                .call(
                    "session/set_config_option",
                    json!({"sessionId": session, "configId": config_id, "value": model}),
                    |_| Ok(()),
                )
                .await?;
            let confirmed = reply["configOptions"].as_array().is_some_and(|options| {
                options
                    .iter()
                    .any(|opt| opt["id"] == config_id && opt["type"] == "select" && opt["currentValue"] == model)
            });
            if !confirmed {
                bail!("Antigravity did not confirm the selected model.");
            }
        }
        Ok(())
    }

    async fn send(&mut self, value: Value) -> Result<()> {
        let mut line = serde_json::to_vec(&value)?;
        line.push(b'\n');
        self.input.write_all(&line).await?;
        self.input.flush().await?;
        Ok(())
    }

    async fn call(
        &mut self,
        method: &str,
        params: Value,
        mut update: impl FnMut(Value) -> Result<()>,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        let mut line = Vec::new();
        loop {
            const MAX_FRAME: u64 = 8 * 1024 * 1024;
            line.clear();
            if (&mut self.output).take(MAX_FRAME + 1).read_until(b'\n', &mut line).await? == 0 {
                bail!("Antigravity disconnected during {method}. Try nexo antigravity login or check agy.");
            }
            if line.len() as u64 > MAX_FRAME || line.last() != Some(&b'\n') {
                bail!("Invalid ACP frame from Antigravity.");
            }
            let mut message: Value =
                serde_json::from_slice(&line).map_err(|_| anyhow::anyhow!("Invalid ACP JSON from Antigravity"))?;
            if message["jsonrpc"] != "2.0" {
                bail!("Antigravity sent an invalid JSON-RPC version.");
            }
            match (message["method"].as_str(), message.get("id")) {
                (Some("session/request_permission"), Some(id)) => {
                    self.send(json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}}))
                        .await?;
                }
                (Some(_), Some(id)) => {
                    self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not supported"}})).await?;
                }
                (Some("session/update"), None) => update(message["params"].take())?,
                (Some(_), None) => {}
                (None, Some(reply_id)) if reply_id.as_u64() == Some(id) => {
                    if let Some(code) = message["error"]["code"].as_i64() {
                        if code == -32000 {
                            bail!("Antigravity requires authentication. Run nexo antigravity login.");
                        }
                        bail!("Antigravity rejected {method} (ACP error {code}). Check agy for details.");
                    }
                    return message.get_mut("result").map(Value::take).context("Antigravity sent no ACP result");
                }
                _ => bail!("Unexpected ACP response from Antigravity during {method}."),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, split};

    #[test]
    fn discovers_model_by_category_before_falling_back_to_the_model_id() {
        let info = json!({"configOptions": [
            {"id":"mode", "type":"select"},
            {"id":"model", "type":"select"},
            {"id":"picker", "type":"select", "category":"model"},
        ]});
        assert_eq!(model_option(&info).unwrap()["id"], "picker");
        let info = json!({"configOptions": [{"id":"model", "type":"select"}]});
        assert_eq!(model_option(&info).unwrap()["id"], "model");
        let info = json!({"configOptions": [{"id":"thinking", "type":"select"}]});
        assert!(model_option(&info).is_none());
    }

    #[tokio::test]
    async fn selects_advertised_model_and_declines_permission() -> Result<()> {
        let (client, agent) = duplex(4096);
        let (output, input) = split(client);
        let mut client = Client { input, output: BufReader::new(output), next_id: 0 };
        let (output, mut input) = split(agent);
        let mut lines = BufReader::new(output).lines();
        let exchanges = [
            (
                json!({"id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}),
                json!({"id":1,"result":{"protocolVersion":1}}),
            ),
            (
                json!({"id":2,"method":"session/new","params":{"cwd":".","mcpServers":[]}}),
                json!({"id":2,"result":{"sessionId":"s","configOptions":[{"category":"model","type":"select","id":"m","currentValue":"default","options":[{"options":[{"value":"neon"}]}]}]}}),
            ),
            (
                json!({"id":3,"method":"session/set_config_option","params":{"sessionId":"s","configId":"m","value":"neon"}}),
                json!({"id":3,"result":{"configOptions":[{"id":"m","type":"select","currentValue":"neon"}]}}),
            ),
            (
                json!({"id":4,"method":"session/prompt","params":{"sessionId":"s"}}),
                json!({"id":"p","method":"session/request_permission","params":{}}),
            ),
            (
                json!({"id":"p","result":{"outcome":{"outcome":"cancelled"}}}),
                json!({"method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}),
            ),
        ];
        tokio::time::timeout(Duration::from_secs(5), async {
            let agent = async {
                for (mut request, mut reply) in exchanges {
                    request["jsonrpc"] = json!("2.0");
                    reply["jsonrpc"] = json!("2.0");
                    let line = lines.next_line().await?.context("Client closed pipe")?;
                    assert_eq!(serde_json::from_str::<Value>(&line)?, request);
                    input.write_all(format!("{reply}\n").as_bytes()).await?;
                }
                input.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"stopReason\":\"end_turn\"}}\n").await?;
                Ok::<_, anyhow::Error>(())
            };
            let client = async {
                let (session, info) = client.session(Path::new(".")).await?;
                assert!(client.set_model(&session, &info, "unknown").await.is_err());
                client.set_model(&session, &info, "neon").await?;
                let mut answer = String::new();
                let result = client
                    .call("session/prompt", json!({"sessionId": session}), |params| {
                        answer.push_str(message_chunk(&params, &session).context("Missing reply text")?);
                        Ok(())
                    })
                    .await?;
                assert_eq!(answer, "hello");
                assert_eq!(result["stopReason"], "end_turn");
                Ok::<_, anyhow::Error>(())
            };
            tokio::try_join!(agent, client)?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        Ok(())
    }
}
