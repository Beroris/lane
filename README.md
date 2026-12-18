<img src="assets/icon.svg" width="64" height="64" alt="">

# Lane

A small, fast project board for Windows that your coding agents can use too.

Lane keeps projects as kanban boards: columns, cards, labels, modules, due dates, Markdown
descriptions, comments and a history of every change. It is one native program written in Rust,
it keeps everything in one file on your PC, and it has an MCP server built in, so Claude Code,
Codex and other agents can read the board, file items, move them and leave comments while you
watch the cards change.

![The board](assets/screenshot.png)

## Install

Download `Lane-<version>-Setup.exe` from the
[latest release](https://github.com/Beroris/lane/releases/latest) and run it. It installs for
your account only and shows up in Settings → Apps like anything else.

Would rather not install? `Lane-<version>-Portable.exe` on the same page runs from any folder
and keeps its boards in a `Lane settings` folder beside itself.

Lane needs Windows 10 (version 1809) or later, 64-bit.

## What's in it

- **Board, list and overview** for each project. Drag cards between and within columns.
- **Items** with a key (`GO-12`), type, priority, labels, a module, a due date, a Markdown
  description with tick boxes, comments and a full history.
- **Each project has its own colour**, which becomes the app's accent while it is open.
- **Each project has its own tile**: letters from its name by default, or an icon you choose
  (PNG, JPEG, ICO, BMP or SVG) from the project menu.
- **Filters** by label, module, priority and type, and an archive instead of a bin.
- **A command palette** (`Ctrl K`) that searches items and runs every command.
- **Dark and light themes** that follow Windows, or stay where you put them.
- **An MCP server** in the same program: `lane.exe mcp`.

## Keys

| Key | Does |
| --- | --- |
| `Ctrl K` or `/` | Search and commands |
| `C` | New item |
| `G` then `O`, `B` or `L` | Go to the overview, board or list |
| `Ctrl 1` to `Ctrl 9` | Switch project |
| `Ctrl B` | Show or hide the sidebar |
| `Ctrl ,` | Settings |
| `Esc` | Close the open item, or clear the filters |
| `Ctrl Enter` | Finish editing a description |

## Connect an agent

Settings → Agents shows these with the right path filled in, ready to copy.

Claude Code:

```
claude mcp add --scope user lane -- "C:\path\to\Lane.exe" mcp
```

Codex:

```
codex mcp add lane -- "C:\path\to\Lane.exe" mcp
```

Anything else that speaks MCP over standard input and output:

```json
{
  "mcpServers": {
    "lane": { "command": "C:\\path\\to\\Lane.exe", "args": ["mcp"] }
  }
}
```

The server works whether or not the app is open. When it is open, changes show within a second.

| Tool | Does |
| --- | --- |
| `list_projects` | Projects with their columns, labels and modules |
| `list_items` | A project's items, filtered by column, label, module, priority or type |
| `get_item` | One item with its description, comments and history |
| `search_items` | Finds items by words in the title, description or key |
| `create_item`, `create_items` | Adds one item, or several at once |
| `update_item` | Changes fields, or moves an item to another column |
| `add_comment` | Leaves a comment under the agent's name |
| `archive_item`, `restore_item` | Puts an item away, or brings it back |
| `create_project`, `create_label`, `create_module` | Sets up somewhere to work |
| `set_project_icon` | Gives a project's tile a picture from a file, or takes it away |

Agents can't delete anything, and a label or module they name has to exist already: a typo gets
an error that lists the real ones instead of a new label. Whatever an agent does is recorded in
the item's history under the name it connected with.

## Where your data lives

In `%APPDATA%\Lane\lane.db`, a SQLite file. Settings → Data opens the folder.

- Name the program something with "Portable" in it (`Lane-Portable.exe`) and it keeps its data in
  a `Lane settings` folder beside itself instead.
- Set the `LANE_DATA` environment variable to a folder to keep it there. This is the way to try
  things on a scratch board, and it applies to the MCP server too.

## Build it

You need Windows 10 or 11 and Rust 1.88 or newer.

```
cargo build --release
```

The program is `target\release\lane.exe`. Put a copy somewhere that won't move before pointing an
agent at it: a running MCP server keeps the file open, which would block the next build.

```
cargo test --workspace              # the store, the MCP server, Markdown and colour maths
node scripts/gen_icon.mjs           # redraws the icon files from code
pwsh scripts/package-windows.ps1    # the installer and the portable exe, in dist/
```

The last one needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`).

## How it's put together

| Folder | Holds |
| --- | --- |
| `crates/lane-core` | The store: SQLite schema, items, ordering, history |
| `crates/lane-mcp` | The MCP server, over any reader and writer |
| `crates/lane-app` | The interface (Slint) and its controller, with nothing Windows-specific |
| `platforms/windows` | The program: window frame, single instance, clipboard, `mcp` and `--quit` |

The app and the server are separate processes sharing the database. The app asks SQLite once a
second whether anything changed, and redraws only when it has.

## Licence

GPL-3.0-only. See [LICENSE](LICENSE). The interface font is Geist, under the SIL Open Font
License ([assets/fonts/Geist-LICENSE.txt](assets/fonts/Geist-LICENSE.txt)).
