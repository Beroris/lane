<img src="assets/icon.svg" width="64" height="64" alt="">

# Lane

A small, fast project board for Windows and Linux that your coding agents can use too.

Lane keeps projects as kanban boards: columns, cards, labels, modules, due dates, Markdown
descriptions, comments and a history of every change to an item. It is one native program written
in Rust, it keeps everything in one file on your PC, and it has an MCP server built in, so Claude
Code, Codex and other agents can read the board, file items, move them and leave comments while
you watch the cards change.

![The board](assets/screenshot.png)

## Install

Download `Lane-<version>-Setup.exe` from the
[latest release](https://github.com/Beroris/lane/releases/latest) and run it. It installs for
your account only and shows up in Settings → Apps like anything else.

Would rather not install? `Lane-<version>-Portable.exe` on the same page runs from any folder
and keeps its boards in a `Lane settings` folder beside itself.

Lane needs Windows 10 (version 1809) or later, 64-bit.

### On Linux

There is no Linux download yet: [build it](#on-linux-1), unpack `Lane-<version>-linux-x86_64.tar.gz`
and copy its `bin` and `share` folders into `~/.local`. Lane is then in the app list, and `lane` is
the command. It needs a 64-bit system with glibc 2.35 or later, such as Ubuntu 22.04, and runs on
Wayland and X11. X11 also needs `libxkbcommon-x11`, the package `libxkbcommon-x11-0` on Ubuntu. On
GNOME, copying and pasting go through Xwayland, which is there unless it was removed. If
`~/.local/bin` is new, sign out and in again so the desktop finds the program there.

## What's in it

- **An inbox** of everything waiting on you, from every project: items in review, and open ones
  labelled `Waiting on me`. Approve them, or send them back with a comment.
- **Board, list and overview** for each project. Drag cards between and within columns.
- **Items** with a key (`GO-12`), type, priority, labels, a module, a due date, a Markdown
  description with tick boxes, comments and a full history. A description that was edited can be
  put back from there.
- **Each project has its own colour**, which becomes the app's accent while it is open.
- **Each project has its own tile**: letters from its name by default, or an icon you choose
  (PNG, JPEG, ICO, BMP or SVG) from the project menu.
- **Filters** by label, module, priority and type, and an archive instead of a bin.
- **A command palette** (`Ctrl K`) that searches items and runs every command.
- **Dark and light themes** that follow the system, or stay where you put them.
- **Automatic backups**, one for each day it is used, and a way to restore them.
- **Sync** between two computers over SSH, with no server in between.
- **An MCP server** in the same program: `lane mcp`.

## Keys

| Key | Does |
| --- | --- |
| `Ctrl K` or `/` | Search and commands |
| `C` | New item |
| `G` then `I`, `O`, `B` or `L` | Go to the inbox, overview, board or list |
| Arrows, `Home`, `End` | Move through the items on the board, list or inbox |
| `Enter` | Open the item the arrows are on |
| `Menu` or `Shift F10` | Its menu |
| `Ctrl Shift` with an arrow | Carry it to another place or column on the board |
| `Tab` | Go on to the open item, or through the buttons |
| `Ctrl Z` | Undo what the notice at the foot of the window offers to |
| `Ctrl 1` to `Ctrl 9` | Switch project |
| `Ctrl B` | Show or hide the sidebar |
| `Ctrl ,` | Settings |
| `Esc` | Close the open item, or clear the filters |
| `Ctrl Enter` | Finish editing a description, or send a comment back |

## Connect an agent

Settings → Agents has the Claude Code command and the JSON below with the right path filled in,
ready to copy.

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

On Linux the program is `~/.local/bin/lane`, written out in full. It needs no environment variables
for this, unless you keep your data somewhere else (see [below](#where-your-data-lives)).

The server works whether or not the app is open. When it is open, changes show within a second.

| Tool | Does |
| --- | --- |
| `list_projects` | Projects with their columns, labels and modules |
| `list_items` | A project's items, filtered by column, label, module, priority or type |
| `get_item` | One item with its description, comments and history |
| `search_items` | Finds items by words in the title, description or key |
| `create_item`, `create_items` | Adds one item, or several at once |
| `update_item` | Changes fields, adds to a description or ticks a box in it, or moves an item to another column |
| `add_comment` | Leaves a comment under the agent's name |
| `archive_item`, `restore_item` | Puts an item away, or brings it back |
| `create_project`, `create_label`, `create_module` | Sets up somewhere to work |
| `set_project_icon` | Gives a project's tile a picture from a file, or takes it away |

With more than one project, an agent has to say which one it means. Several agents can work on a
board at once: each change is saved whole or not at all, and an agent can't replace a description
that has been edited since it read it.

Agents can't delete anything, and a label or module they name has to exist already: a typo gets
an error that lists the real ones instead of a new label. Whatever an agent does to an item is
recorded in its history, under the name the agent connected with. Making a project, label or
module and changing a project's icon aren't recorded anywhere.

To give an agent less, put one of these after `mcp`. The server then neither lists nor runs the
other tools.

| Option | Allows |
| --- | --- |
| `--read-only` | `list_projects`, `list_items`, `get_item` and `search_items` |
| `--read-and-add` | The same, and `create_item` and `create_items` |

Both options need Lane 1.2.0 or later. Lane 1.1.0 ignores them and gives the agent full access.

## The inbox

It lists what needs you, from every project, the latest first:

| What's there | Approve | Send back or answer |
| --- | --- | --- |
| Items in a review column | Moves it to done | Adds your comment and moves it to in progress |
| Open items labelled `Waiting on me` | Takes the label off, so work can go on | Adds your comment and takes the label off |

Add a label called `Waiting on me` to a project to use the second kind. Agents are told how the
inbox works when they connect.

## Where your data lives

In `%APPDATA%\Lane\lane.db`, or `~/.local/share/lane/lane.db` on Linux, a SQLite file. Settings → Data opens the folder.

The first time Lane or an agent uses the board on a day, it is copied to the `backups` folder
beside it. The last seven are kept. Settings → Data lists them and restores one; what was on the
board is backed up first, so a restore can be undone the same way.

- Name the program something with "Portable" in it (`Lane-Portable.exe`) and it keeps its data in
  a `Lane settings` folder beside itself instead.
- Set the `LANE_DATA` environment variable to a folder to keep it there. This is the way to try
  things on a scratch board, and it applies to the MCP server too.
- On Linux, `XDG_DATA_HOME` moves it as it does for other programs. Some agents, Codex among them,
  start servers without your variables. If you use this one or `LANE_DATA`, put it in the agent's
  entry for Lane too, or the agent gets a board of its own.

Don't put the file in a synced or network folder to share it. SQLite can't keep it whole when two
computers use it that way. Use [sync](#the-same-board-on-two-computers) instead.

## The same board on two computers

Lane can keep one board on two computers. Each has all of it, and you and your agents can work on
either while the other is off. When both are on, a change shows on the other one within a few
seconds.

A Linux computer connects to the other one over SSH. The other can run Windows or Linux, and needs
Lane and an SSH server. Lane itself never listens on the network.

1. On the Linux computer, make a key without a passphrase for this alone:
   `ssh-keygen -t ed25519 -f ~/.ssh/lane-sync`.
2. On the other computer, add the public key to the SSH server's `authorized_keys` with the one
   command it may run in front of it:

   ```
   restrict,from="192.168.1.0/24",command="cmd /c C:\path\to\Lane.exe sync-serve" ssh-ed25519 AAAA...
   ```

   `from` is the network the key works on: change it to yours, or leave it out. A path with spaces
   needs `\"` on both sides of it. `cmd /c` is for Windows only: without it, an SSH server that uses
   PowerShell doesn't wait for Lane. On Windows, the file for an administrator's account is
   `C:\ProgramData\ssh\administrators_authorized_keys`. Edit it from an elevated prompt and keep
   its permissions, or the SSH server ignores it.
3. Name that computer in `~/.ssh/config` on the Linux one, then run `ssh my-pc-lane` once in a
   terminal to accept its host key. It then waits without printing anything. Press `Ctrl C`.

   ```
   Host my-pc-lane
     HostName my-pc.local
     User me
     IdentityFile ~/.ssh/lane-sync
     IdentitiesOnly yes
   ```
4. In Lane on the Linux computer, open Settings → Sync → Connect and give `my-pc-lane`. That
   computer gets the other one's board. If it has projects of its own, "Combine boards" keeps the
   projects of both.

Lane then runs `lane sync` as a systemd user service, so agents' changes are sent with the window
closed. "Turn off" in Settings removes it.

- When both computers change the same field of an item, the later change stays. Changes to different
  fields are all kept. The item's history keeps a title, move or description that lost.
- When one computer deletes an item and the other changes it before hearing of that, the item stays.
- New items get even numbers on one computer and odd ones on the other, so numbers have gaps.
- After you restore a backup, sync waits until you say in Settings which board both should have.
- It works between two computers, not more. Both need the same version of Lane's sync.

## Build it

You need Windows 10 or 11 and Rust 1.88 or newer.

```
cargo build --release -p lane-windows
```

The program is `target\release\lane.exe`. Put a copy somewhere that won't move before pointing an
agent at it: a running MCP server keeps the file open, which would block the next build.

```
cargo test --workspace              # the store, the MCP server, Markdown and colour maths
node scripts/gen_icon.mjs           # redraws the icon files from code
pwsh scripts/package-windows.ps1    # the installer and the portable exe, in dist/
```

The last one needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`).

### On Linux

```
scripts/package-linux.sh                                      # dist/Lane-<version>-linux-x86_64.tar.gz
cargo test -p lane-core -p lane-mcp -p lane-app -p lane-linux
```

Rust and a C compiler are all it takes. A program built on Linux needs the glibc of the system it
was built on, or a later one, so build one to share on Ubuntu 22.04 or in a container of it. The
script also runs on Windows, in Git Bash, with [Zig](https://ziglang.org) and
`cargo install cargo-zigbuild`, and there it always builds for glibc 2.35.

## How it's put together

| Folder | Holds |
| --- | --- |
| `crates/lane-core` | The store: SQLite schema, items, ordering, history, backups, sync |
| `crates/lane-mcp` | The MCP server, over any reader and writer |
| `crates/lane-app` | The interface (Slint) and its controller, with nothing tied to one system |
| `platforms/windows` | The program: window frame, single instance, clipboard, `mcp`, `sync-serve` and `--quit` |
| `platforms/linux` | The same for Linux: Wayland and X11, the desktop's theme and file dialog, the app list entry, `sync` and its service |

The app and the server are separate processes sharing the database. The app asks SQLite once a
second whether anything changed, and redraws only when it has.

## Licence

GPL-3.0-only. See [LICENSE](LICENSE). The interface font is Geist, under the SIL Open Font
License ([assets/fonts/Geist-LICENSE.txt](assets/fonts/Geist-LICENSE.txt)).
