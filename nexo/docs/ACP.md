# nexo in your editor (Agent Client Protocol)

`nexo acp` runs nexo as an [Agent Client Protocol](https://agentclientprotocol.com) server on
stdin and stdout. An editor starts it, and nexo works there with the same loop, RACE, tools and
sessions as in the terminal. The editor draws the conversation, the tool calls and the diffs, and
asks you before nexo edits or runs something.

Set nexo up once in a terminal first (`nexo doctor` checks it): a provider and a key, or
`nexo auth login`. The editor cannot sign in for nexo.

Options before the word `acp` apply to every session: `nexo --provider openai --model gpt-5 acp`
(`--provider` alone runs that provider's own default model, not the model set for the previous one),
`nexo --permission-mode accept-edits acp`, `nexo --log /tmp/nexo-acp.log acp`.
Nothing but protocol JSON goes to stdout; logs go to stderr and to `--log`.

## Zed

Open the settings (`zed: open settings`) and add nexo under `agent_servers`:

```json
{
  "agent_servers": {
    "nexo": {
      "command": "nexo",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

Then open the agent panel, press `+` and pick **nexo**. If `nexo` is not on the PATH Zed sees, give
the full path in `command`. The permission modes show in the panel's mode picker.

## VS Code

Install the [ACP Client extension](https://marketplace.visualstudio.com/items?itemName=formulahendry.acp-client),
then add an agent in its settings and connect from the ACP panel. For example, in `settings.json`:

```json
{
  "acp.agents": {
    "nexo": { "command": "nexo", "args": ["acp"], "env": {} }
  }
}
```

## JetBrains (IntelliJ IDEA, PyCharm, WebStorm, ...)

In the AI Assistant chat, open the agent menu, choose **Add custom agent** and edit
`~/.jetbrains/acp.json`:

```json
{
  "agent_servers": {
    "nexo": {
      "command": "nexo",
      "args": ["acp"]
    }
  }
}
```

Reopen the chat and pick nexo from the agent list.

## Neovim

### CodeCompanion

```lua
require("codecompanion").setup({
  adapters = {
    acp = {
      nexo = function()
        return require("codecompanion.adapters").extend("gemini_cli", {
          name = "nexo",
          formatted_name = "nexo",
          commands = { default = { "nexo", "acp" } },
        })
      end,
    },
  },
  strategies = { chat = { adapter = "nexo" } },
})
```

The adapter name and the way it is extended differ between CodeCompanion versions; what matters is
the command, `nexo acp`, and that the adapter speaks ACP over stdio.

### avante.nvim

```lua
require("avante").setup({
  provider = "nexo",
  acp_providers = {
    nexo = {
      command = "nexo",
      args = { "acp" },
      env = {},
    },
  },
})
```

## What works

| ACP | In nexo |
| --- | --- |
| `initialize` | protocol version 1; no sign-in methods (use `nexo auth login`) |
| `session/new` | a new nexo session in `cwd`; stdio, `http` and `sse` MCP servers (with headers) from `mcpServers` are added to nexo's MCP client for that session; `initialize` advertises `mcpCapabilities` http and sse |
| `session/load` | resumes a recorded nexo session by its id and replays it (messages, tool calls) |
| `session/list` | lists recorded sessions, optionally filtered by absolute `cwd` |
| `session/prompt` | one turn of the normal agent loop; text, resource links and embedded files are read; images (base64 `data` with a PNG, JPEG, GIF or WebP `mimeType`) are attached to the message; an image with only a `uri`, and audio, return an error. A text that starts with `/compact`, `/clear`, `/model <name>` or `/goal <text\|clear\|pause\|resume>` runs that command and answers with what the agent says |
| `session/update` | `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update` (kind, status, file locations, diffs for edits and writes), `plan` (from the model's task list), `current_mode_update`, `available_commands_update` (sent after `session/new` and `session/load`) |
| `session/cancel` | interrupts the turn; the prompt ends with `cancelled` |
| `session/set_mode` | `ask`, `accept-edits`, `yolo`, `read-only`, `plan` (nexo's permission modes) |
| `session/request_permission` | sent whenever nexo would ask you: Allow, Always allow (when nexo has a rule for it), Reject; the model's questions and plans to approve come the same way |
| `fs/read_text_file`, `fs/write_text_file` | when the editor offers them, nexo's `read`, `write` and `edit` go through them, so unsaved buffers are seen and edits land in the buffer; otherwise nexo uses the disk |
| `terminal/create`, `terminal/wait_for_exit`, `terminal/output`, `terminal/kill`, `terminal/release` | when the editor offers `terminal`, a foreground `bash` call runs in its terminal, shown live in the tool call (`content: [{type: "terminal", terminalId}]`) and kept there when it ends. A timeout or a cancel kills the command, and the terminal is always released. `bash` with `background: true` stays a nexo process (the `jobs` tool needs its output), and so does every call when the editor has no terminal; with the OS sandbox on (`permissions.sandbox`) every `bash` call runs in nexo, sandboxed, because the editor's terminal is not sandboxed |

## Left out

- Audio in prompts: nexo has no audio message part, so `audio` stays `false` and an audio block is refused with an error.
- Image blocks that carry only a `uri`.
- Slash commands other than the four listed: the ones that need the terminal screen are not offered.

A session is a nexo session: it shows in `nexo sessions`, and `nexo --resume <id>` opens it in the
terminal once the editor has closed it.
