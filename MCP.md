# MCP control

MCP (Model Context Protocol) lets compatible assistants control an existing Hydra window.
Read the [official MCP introduction](https://modelcontextprotocol.io/docs/getting-started/intro) to learn how the protocol connects assistants and tools.
The optional `hydra-mcp` executable connects your assistant to the desktop application.
It exchanges protocol messages through standard input and standard output.
It does not launch another Hydra window.
The default build and plugin do not expose this interface.

## Build and start

- Build the application and companion:

```bash
cargo build --release -p hydra-rust -p hydra-mcp --features hydra-rust/mcp,hydra-rust/javascript
```

- Start the application with local control enabled:

```bash
target/release/hydra --mcp
```

- Add the companion to your MCP client's configuration.
- Replace the example path with your checkout's absolute path.

```json
{
  "mcpServers": {
    "hydra": {
      "command": "/absolute/path/to/hydra-rust/target/release/hydra-mcp"
    }
  }
}
```

Your MCP client launches the companion.
Keep Hydra running while using its tools.
For example, ask your assistant to inspect Hydra's status with `get_status`.

## Tools

| Tool | Action | Example arguments |
|---|---|---|
| `get_status` | Read playback, parameters, active scene, and errors | `{}` |
| `get_script` | Read the editor script and language | `{}` |
| `set_script` | Replace editor contents without evaluation | `{"code":"osc().out()","language":"javascript"}` |
| `evaluate` | Evaluate and wait for graphics compilation | `{"reset_buffers":false}` |
| `set_parameter` | Update a declared parameter without recompilation | `{"name":"Frequency","value":12}` |
| `set_playback` | Set speed or tempo | `{"speed":0,"tempo":60}` |
| `list_scenes` | List occupied bank slots | `{}` |
| `recall_scene` | Recall and evaluate a saved scene | `{"bank":1,"slot":2}` |
| `list_gallery` | Search gallery filenames, code, and metadata | `{"query":"noise","offset":0,"limit":20}` |
| `get_gallery_script` | Read code, metadata, and parent history | `{"id":"rangga_4"}` |
| `load_gallery_script` | Load gallery code without evaluation | `{"id":"rangga_4"}` |
| `capture_frame` | Return a rendered PNG image without editor overlays | `{"max_size":512}` |

PNG means Portable Network Graphics.
Scene banks and slots use one-based numbers.
Banks range from 1 to 4.
Slots range from 1 to 16.
For example, `{"bank":2,"slot":3}` selects the third slot in the second bank.

Gallery searches return a loading status while the initial index builds.
Retry `list_gallery` when `"loading"` is `true`.
For example, repeat `{"query":"noise"}` after indexing finishes.
Gallery loading preserves local module paths and the selected scripting language.
Scripts still require explicit evaluation after loading.

Captures preserve the output's aspect ratio.
Their maximum dimension ranges from 16 to 512 pixels.
For example, `{"max_size":256}` requests an image no larger than 256 pixels.
Keep the window visible when requesting captures.

## Editing and evaluation

- Call `set_script` or `load_gallery_script` to prepare editor contents.
- Inspect the code with `get_script`.
- Call `evaluate` explicitly to change the live rendering.
- Inspect failures with `get_status`.

For example, stage this JavaScript script:

```json
{
  "code": "osc(parameter('Frequency',10,1,30)).out()",
  "language": "javascript"
}
```

Then call `evaluate` with `{}`.
Call `set_parameter` with `{"name":"Frequency","value":12}` to change its frequency.
Parameter values must stay inside their declared bounds.
Failed evaluation preserves the last accepted rendering.
Feedback stays intact unless `reset_buffers` is `true`.

## Local connection

The application listens only on the local computer.
The default port is `42857`.
It creates a fresh access token in `~/.hydra-mcp-42857.json`.
On Unix systems, only the file owner can read this file.
The companion reads it automatically and reconnects after application restarts.
Normal application shutdown removes the matching endpoint file.

Use another port for a second window:

```bash
target/release/hydra --mcp-port 43123
target/release/hydra-mcp --port 43123
```

Configure the client's companion arguments as `["--port","43123"]`.
For a custom endpoint file, use `hydra-mcp --endpoint /absolute/path/to/endpoint.json`.

Requests use bounded queues and a 20-second application timeout.
Disconnecting cancels queued work and unaccepted evaluations.
MCP suits preparation, scene selection, and higher-level control.
Use OSC (Open Sound Control) or MIDI (Musical Instrument Digital Interface) for timing-sensitive performance changes.
For example, use MCP to prepare a scene and MIDI to control its live parameters.
