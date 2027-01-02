# Write a Parlo plugin

A plugin is a small program, compiled to WebAssembly, that Parlo runs in a sandbox. Anyone can write one, package it and give it to others. This page goes from nothing to a plugin in your Parlo, then to sharing it.

| Folder | What it is |
|---|---|
| `plugins/sdk/parlo-plugin` | the SDK: handlers for what Parlo delivers, and typed calls to Parlo |
| `plugins/sdk/parlo-plugin-types` | the data both sides exchange |
| `plugins/sdk/wit/plugin.wit` | the API itself: every call there is |
| `plugins/sdk/template` | the smallest plugin, which `new.py` copies |
| `plugins/sdk/sample` | a small plugin that also keeps a record |
| `plugins/sdk/scripts` | `new.py`, `package.py` and two for maintainers |
| `plugins/<name>` | a plugin that ships with Parlo. Each has a branch of its own, `feat/plugin-<name>`; the `release` branch has those that ship |

What a plugin may do is in Part I of [`docs/PLUGINS.md`](../docs/PLUGINS.md); the sections named below (S3 and so on) are its sections. Part II and [`docs/specs/`](../docs/specs/) are drafts. The names of [phase 4](../docs/specs/phase-4.md), checks before a send among them, work already; the literals of those carry a revision, as in `ticket-band@1`. The other drafts cannot be called yet.

The names of phase 5 (sends by a plugin, web services, commands, schedules, edited and deleted messages) are in the SDK behind its feature `phase-5`: `parlo-plugin = { path = "...", features = ["phase-5"] }`. Parlo runs them, and the three plugins that need them show how. They are drafts: their shape may still change, and a plugin that uses one is then built again.

The names of phase 6 (calls and their sound, files in folders the user picks, requests from other programs, the command line) are there too, behind the feature `phase-6`, which includes the other.

The API is `0.1.0`, and the names S6 lists as the contract are frozen: a plugin that keeps to them runs on every later Parlo with a 0.1 API. `api` in the manifest is the oldest patch your plugin works on, so raise it only when you need something that came later. A plugin built for the candidate, `0.0.1`, is refused: write `api = "0.1.0"` and build it again with this SDK.

## Your first plugin

You need [Git](https://git-scm.com), [rustup](https://rustup.rs), Python 3.11 or later, and a Parlo that has the **Plugins** page, which the button above Settings opens. On Windows, Rust also needs the Visual Studio Build Tools, which rustup offers to install.

1. **Get this repository,** and stay in its folder for the commands below.

   ```
   git clone https://github.com/drecchia/parlo.git
   cd parlo
   ```

2. **Make the plugin.** The id is `<publisher>.<name>`, in small letters, digits and `-`. The last argument is the folder, which can be anywhere.

   ```
   python plugins/sdk/scripts/new.py you.first "First" ../first
   ```

   Without a folder it goes to `plugins/<name>/` of this repository, which is for plugins that ship with Parlo.

3. **Build it.** The first time, rustup also downloads the compiler and its WebAssembly target.

   ```
   python plugins/sdk/scripts/package.py ../first
   ```

   This writes the folder `../first/target/packages/you.first/`, for you, and the same as one file, `../first/dist/you.first-0.1.0.parlo-plugin`, for others. It also writes `../first/parlo-plugins.json`, which makes the folder a repository others can add (see "Share and update your plugin"). `--out <dir>` puts the package elsewhere, without that file; with `CARGO_TARGET_DIR` set, the folder is in `packages/` there.

4. **Give it to Parlo.** Either way, read what it asks for and press **Allow and turn on**.

   - While you work on it: `parlo plugin dev ../first/target/packages/you.first --profile real` copies it to your Parlo's development folder now and at every build, and prints its log. In Parlo, open **Plugins**; if it is not there, press **Add** and **Look in the development folder again**, then **Install...** beside it. Without a terminal, press **Add** and **Open the development folder**, and copy the folder `you.first` there.
   - As other people will: **Plugins**, **Add**, **Install from a file...**, and pick the `.parlo-plugin` file, or drop it on the page.

   `parlo` is the program you downloaded, whatever its file is called; one built from source is called `zapfast`.

5. **Try it.** Open the menu of any message and pick **Say hello**. The greeting appears under the message.

## Changing it

| File | What to change |
|---|---|
| `src/lib.rs` | what the plugin does |
| `parlo-plugin.toml` | what it asks for: events, places in the interface, checks before a send, settings (S3, S5, S8). Parlo refuses an entry it does not know |
| `i18n/<locale>.json` | translations of the English texts, from the manifest and the code alike |
| `assets/` | images |
| `tests/*.toml` | stories, see below |
| `LICENSE`, `README.md` | go into the package when they are there |

Build again after each change. With `parlo plugin dev` running, an open Parlo takes the new build by itself; without it, copy the folder again and press **Load again** on the plugin's page, which **Configure** opens.

What to know before writing more:

- An instance starts when there is something for it and may end at any moment. What must not be lost goes into `store`, and the same delivery can come twice (S4).
- Parlo draws the interface from trees the plugin sends with `ui::set`, and keeps them. Send the menus on `ready` (S7).
- There are no files and no network. A panic ends the instance.
- A click says which message or chat it was on, not what it says. `message.stored` brings the text of messages that arrive while the plugin is on; `messages.read`, a draft, reads one you know the name of.
- `outbox.send` sends a message, with `messages:send`: within the user's limits and the account's pace, or at once when the user confirmed it in the Forward dialog. `outbox.status` says what became of it.
- `ready` does not come each time Parlo opens, only after enabling, an update or a failure (S4). After that the first delivery is whatever happens next.
- An event or a click whose handler returns an error is not tried again. The error's code goes to the log, and for a click Parlo also tells the user that the plugin may not have done what they asked. When you show what went wrong yourself, return no error, or they are told twice. For an event nobody is told but the log.
- `log` and what is printed to standard error go to `logs/plugins/<id>.log`, in Parlo's state folder; `parlo plugin logs <id>` prints it. What a panic prints goes there too. Never write message text, phone numbers or keys there.

## Testing it

`cargo test`, in the plugin's folder, runs the Rust tests on your computer. Keep decisions in functions that do not call Parlo, as `greeting` in the template, and test those.

A story runs the built plugin in Parlo's real host, without a window, against a made-up account and a provider on your own computer:

```
parlo plugin test ../first/target/packages/you.first
```

It runs every `tests/*.toml` of the package folder, each in a new account with the plugin turned on:

```toml
about = "A click says hello under the message"

[[messages]]        # there before the plugin
id = "m1"
text = "Hi"

[[steps]]
click = { message = "m1", label = "Say hello" }

[[steps]]
band = { message = "m1", lines = ["Hello, world!"] }
```

| Before the steps | |
|---|---|
| `[settings]` | the plugin's settings; `provider = "test"` is the made-up provider |
| `updates-from = "0.0.2"` | the plugin was there in this version, with these `[settings]`, and on: the story plays the update. It stands before the first table |
| `[with."<id>"]` | another plugin that is on, with its `settings`: a package built in the folder beside the tested one |
| `[[accounts]]` | `id`, `name`, `number`, `state` (`connected`). The first is on screen; without any there is one |
| `[[chats]]` | `id`, `account` (the first one), `name`, `kind` (`direct`, `group`, `broadcast`, `channel`), `lid` (the privacy id of a person, as in `99999@lid`), `locked`, `blocked`, `can-write`, `settings`. Without any, there is one direct chat, `ana` |
| `[[messages]]` | `id`, `chat` (the first one), `kind` (`text`, `audio`, `image`, `video`, `document`, `sticker`, `location`, `contact`, `poll`), `content` (the other fields of that kind), `text`, `from-me`, `missing` (its file cannot be downloaded) |
| `[[replies]]` | the provider's, in order: `text`, or `status` with `retry-after` |
| `[[outcomes]]` | how WhatsApp takes what the plugin sends, in order: `state` (`sent`, `failed`, `unknown`), and for `failed` a `code`, `retryable` or `rate`. Without any, all is sent |

| Step | |
|---|---|
| `arrives = { id, ... }` | a new message, with the keys of `[[messages]]` |
| `click = { message, label }` | uses an item of the menu or a button of the band; or `chat` in place of `message`. `at` (`composer-band`, `poll-band`, `settings-band`, `dialog`) for a button in one of those, and `values` for what is typed in the fields beside it |
| `set = { key, value, chat }` | changes a setting, of one chat when `chat` is there |
| `restart = "trap"` or `"close"` | the instance fails, or Parlo closes and opens |
| `band = { message, lines }` | the band says this: a line per text, progress or `[button]`; none when empty |
| `spot = { at, chat, lines }` | the same, for the places of `at` |
| `menu = { message, items }` | the plugin's items; or `chat` in place of `message` |
| `record = { message, key, value }` | a record's value; without `value` there is none; `chat` in place of `message`, or neither for the app |
| `requests = 1` | requests made to the provider so far |

A story begins at noon on a Wednesday, and its accounts take none of the breaks their pace would draw at random; the rest of the pace holds. When a send did not leave, `outgoing` says what it waits for.

For a plugin that reaches out, with `[[http]]` (`status`, `content-type`, `body`) and `[[processes]]` (`exit`, `stdout`, `stderr`) for what servers and programs answer, in order. In `[settings]` a `list@1` is an array of tables, each with an `id`, a `secret@1` is any text, and a chat's `choices@1` is an array of those ids:

| Step | |
|---|---|
| `fetched = [{ url, method, form, json, headers }]` | the requests made so far; only what you name is looked at, and a file in `form` is its name |
| `ran = [{ command, args }]` | the commands run so far; a `{ file }` is its text |
| `mentions = { chat, text, items, line }` | the names offered for a text, and the line above the message box |
| `types = { chat, text }`, `box = { chat, text }` | the user writes in the message box; what it, or the draft, holds |
| `copied = "..."`, `toasts = ["..."]` | the clipboard; the notices since the last such step |
| `locks = true` | the app lock closes; `false` opens it |
| `hides = { chat }` | the phone locks a chat; `locked = false` unlocks it |

For a plugin with checks before a send:

| Step | |
|---|---|
| `send = { id, chat, text }` | the user sends a text; once it left, it is a message with this id |
| `edit = { message, text }` | the user edits a message of ours |
| `clear = { chat }` | the user clears a chat |
| `card = { chat, text, findings, lines, gone }` | what the card of the held text says; only what you name is looked at |
| `press = { chat, label, answers }` | presses a button of the card, after ticking these answers |
| `sent = ["..."]` | the texts that left so far, in order |
| `box = "..."` | what was given back to the message box |

For a plugin that sends, or that adds places to the Forward dialog:

| Step | |
|---|---|
| `account = { id, state }` | an account changes its state; `removed` unlinks it, and one that is not there is linked |
| `rows = { from, messages, items, refused }` | the plugin's rows for these messages of the chat `from`: their labels, or the names of their accounts, and in `refused` why one does not take them, by its id |
| `forward = { from, messages, row, to, prompt }` | the user confirms the dialog |
| `dialog = "closed"` | how that went, or the reason the dialog shows |
| `outgoing = [{ chat, account, kind, text, reply-to, blob, state }]` | the messages the plugin sent, in order; only what you name is looked at |
| `tickets = { waiting, parked, ended }` | how many sends of the plugin's there are |
| `pace = { chat, blocked-by }` | why the first waiting send of a chat waits |
| `paces = "refused"` | WhatsApp refuses for the rate; `resume` starts again, `pause` and `unpause` are the user's switch |

For a plugin of phase 6. `[[files]]` (`path`, and `text` or `seconds` for a recording) are in the story's folder, which every `folder@1` setting is, without being set; `{files}` in what is asked or typed is its path. `[env]` is the environment, and `[[numbers]]` (`number`, `on-whatsapp`) what WhatsApp says of a number; those left out are on it.

| Step | What it does |
|---|---|
| `call = { id, chat?, phase, from-me?, video?, group?, link?, audio?, outcome? }` | a call is up (`active`) or over (`ended`); with `audio = true` its sound can be had. Other steps name it with `call = "..."` instead of `message`, also `spot = { at = "call-band", ... }` |
| `sound = { call, side, seconds, after-pause? }` | `ours` or `theirs` is heard that long |
| `strip = { call, recording }` | whether Parlo's own mark says that the plugin listens |
| `file = { path, text?, exists? }` | a file of the folder; `*` stands for a part of its name |
| `saves = { path }` | the user kept a copy under this name |
| `asks = { method?, path, headers?, token?, json? \| text? \| form?, status?, answer?, answer-headers?, lacks?, keep?, listener? }` | another program asks the listener. `token` is `right` (the default), `wrong` or `none`. `answer` is a part of the JSON, an array by its first items, or a part of the text; of `text/event-stream`, of the first JSON in it. `lacks` are texts it must not have. `keep = { job = "id" }` remembers a field (`a.b`, `a.0.b`) or a header, and later steps write it as `{job}` in a path, a header or the JSON |
| `asks = { ..., id = "a", open = true }` | the same, and the story goes on while it waits |
| `answered = { id, status?, answer?, answer-headers? }` | what it got in the end; 503 when Parlo closed |
| `hangs-up = "a"` | whoever asked leaves before the answer |
| `runs = { command, args?, input?, output?, exit?, error? }` | the user runs the plugin's command. `input` and `output` are lines, and a table is one line of JSON; the output may come in any order |
| `unread = { chat?, count }` | how many messages of a chat are unread |
| `plugin = "on"` | the plugin is on; `"off"`, that an update turned it off |
| `setting = { key, value? }` | the value in force for the app; without `value`, none |

`locks = true` also sets an app lock, and with one a listener answers 503.

Texts are the English ones. A check waits up to ten seconds to come true. The plugin sees the chat `ana` as `ana@s.whatsapp.net` (a group ends in `@g.us`, a broadcast list in `@broadcast`, a channel in `@newsletter`); a story always says `ana`. No step plays an update.

`parlo plugin validate <package>` checks the manifest, the translations and what the component calls. `validate` and `test` open no window and no account. In PowerShell add `| Out-Host`, or it does not wait for the program. In `dev` and `logs`, `--profile real` is your own Parlo.

Without such a Parlo, `bash plugins/sdk/scripts/check-packages.sh <parlo checkout> <package>...` reads packages with the code of a checkout that has `src/plugins/` (the branch `feat/plugin-host`, or `release`). It plays no story.

## Share and update your plugin

**The package.** Send people the `.parlo-plugin` file of `dist/`. It holds everything, and they need nothing but Parlo: **Plugins**, **Add**, **Install from a file...**. Parlo tells them that nobody checked it and shows what it asks for. Ids that begin with `parlo.` are refused from a file.

Before you do, have it read by someone else, or by an agent with the skill [review-parlo-plugin](../.claude/skills/review-parlo-plugin/SKILL.md).

**An update, by file.** Raise `version` in `parlo-plugin.toml`, build, and send the new file, which is installed the same way. Settings and records stay. Parlo refuses an older version than the one installed, and asks for consent again, since a file does not prove who made it. Nothing tells people that a newer version exists: that part is yours, or use GitHub.

**From GitHub, with updates.** *Tried so far only against a local server, not yet against the real GitHub: try your repository in your own Parlo before you tell others.* The folder of your plugin is a repository as it is, once it is built:

```
python plugins/sdk/scripts/new.py you.first "First" ../first
python plugins/sdk/scripts/package.py ../first
```

Commit it, with the two things `package.py` wrote, and push. Several plugins share one repository with `package.py ../mine/first ../mine/second --repository ../mine`.

```
parlo-plugins.json                               the index
parlo-plugins.sig                                its signature, optional
dist/<publisher>.<name>-<version>.parlo-plugin   every version there is
```

On the Plugins page people press **Add**, **Add repository…** and paste the address of your repository, or of the folder in it that has the index. Your plugins are then under **Available**. Parlo downloads the finished package of those they install, and looks for newer versions about once a day.

- Parlo compiles nothing and runs no script of yours, so the repository must be public and hold the built package. Give people the address of a branch or a tag, not of a commit. A branch with a slash in its name cannot be used, nor a tag that looks like a commit, such as `20261229`.
- To release, raise `version`, build, and commit everything together. For a few minutes after a push GitHub may serve an old one of the files; Parlo tries again later.
- **Never change a package that is published,** nor take it away: another content is another version, and Parlo refuses it. `package.py` leaves the older versions there, so that an older Parlo finds the newest it can run.
- No version is installed by itself, signed or not. Parlo shows quietly, beside the Plugins button, that there is a newer one, and each person clicks **Update**. One that asks for more, or has a new name in any language, shows the consent first: ask for new permissions only when you need them. Until then the old version goes on working, so expect people on several versions.
- A version that cannot start or keeps failing stays until the person goes back by hand or takes your repair. If Parlo itself went down while your plugin ran, within 24 hours of the update, Parlo goes back at the next start and then offers only a higher version. Either way, raise `version` for the repair. What a version wrote into the records stays, so each version must be able to read the records of the next one, or ignore them.
- Sign your repository, above all if a plugin of it reads chats or checks what is sent. Without a signature, whoever gets into your repository controls the plugin in every Parlo that has it, and the consent page says so.

  ```
  parlo plugin key ../first.key                                    # once: makes your key, and prints its public half
  parlo plugin sign ../first/parlo-plugins.json --key ../first.key # after each change of the index, before you commit
  ```

  Without a new signature Parlo takes nothing of a changed index. Keep the key file out of the repository (`key` warns when it is inside one), and keep a backup of it: who has it can publish as you. Once you sign, Parlo takes only versions signed with the same key. If you lose it, nobody gets your updates any more: each person has to remove the repository and its plugins, together with what they kept, and add them again.

**The index.** `package.py` writes it. `name`, `experimental` and `needs` are yours to change, and stay when it writes again:

```json
{
  "format": 1,
  "name": "Ada's plugins",
  "serial": 1,
  "plugins": [
    {
      "id": "ada.first",
      "name": "First",
      "description": "Says hello under a message.",
      "i18n": { "pt-BR": { "name": "Primeiro", "description": "Diz olá embaixo de uma mensagem." } },
      "icon": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" ...>...</svg>",
      "experimental": true,
      "versions": [
        {
          "version": "0.1.0",
          "api": "0.1.0",
          "needs": ["option:hook.sender@1"],
          "file": "dist/ada.first-0.1.0.parlo-plugin",
          "size": 48213,
          "sha256": "..."
        }
      ]
    }
  ]
}
```

- `id`, `version`, `api`, `size` and `sha256` are those of the package. Parlo refuses a package that is not the one the index names.
- `file` is the package's path from the folder of the index: names of letters, digits and `-_.+`, with `/` between them. `dist/` is the custom, not a rule.
- **Raise `serial` at each change** you make by hand. Parlo refuses an index with a smaller one than it had, and one above 9007199254740991 (2^53 - 1). Always go on from the index that is published: from an older copy the number would be too small, and people would keep reading "Try again later".
- `needs` are names of `host.has` without which the version makes no sense. A Parlo that lacks one offers an older version, or says that the plugin needs a newer Parlo.
- `icon` is an SVG of at most 4 KiB, of plain shapes: paths, circles, rectangles and lines, without links, styles or text. With `currentColor`, or all in white or all in black, it takes the colour of the text. `i18n`, `icon`, `experimental` and `needs` may be left out.
- Something wrong in the index refuses all of it, and people keep the one before. The limits are in S9.
- **Sign it:** `parlo plugin sign parlo-plugins.json --key ../first.key`, as the last step before each commit, since it signs the exact bytes of the index. It first checks that every package is the one the index names. Commit index, signature and packages together. Once you sign, Parlo takes your index only with that key.

The rules are in S9 of [`docs/PLUGINS.md`](../docs/PLUGINS.md), and what remains at risk in S5.

**The source.** Outside this repository the plugin finds the SDK by a path to your checkout, which nobody else has. To publish the source, use the other form in its `Cargo.toml`:

```toml
parlo-plugin = { git = "https://github.com/drecchia/parlo", rev = "<commit>" }
```

Name a commit, not a branch: `fork-base` is rewritten each time it follows upstream.

## A plugin that ships with Parlo

It is a branch of this repository, `feat/plugin-<name>`, and changes nothing outside `plugins/<name>/`, so any number of them merge without a conflict. Propose it in an [issue](https://github.com/drecchia/parlo/issues) first; the owner decides what ships.

1. Start from the base, with an id that begins with `parlo.`:

   ```
   git fetch origin
   git switch -c feat/plugin-<name> origin/fork-base
   python plugins/sdk/scripts/new.py parlo.<name> "<Name to show>"
   ```

   This makes `plugins/<name>/`, a Cargo workspace of its own. Commit its `Cargo.lock` too. No list names it: the build finds `plugins/*/parlo-plugin.toml`.

2. Build and test it alone. Without `--out`, the packages go to `target/plugins/packages/`.

   ```
   cd plugins/<name>
   cargo test
   cd ../..
   python plugins/sdk/scripts/package.py plugins/<name>
   ```

3. Check that `git diff --name-only origin/fork-base...HEAD` lists only its folder. Something missing in the SDK or in Parlo is a change of its own, made first, in `fork-base` or `feat/plugin-host`.

4. A maintainer publishes the branch and adds it to `FEATURES`, as [`FORK.md`](../FORK.md) says ("Plugins"). From then on each build of Parlo carries the plugin, off until the user allows it, and updates it with Parlo.

A plugin that replaces a feature still compiled into Parlo stays hidden until the feature's old branch leaves `FEATURES`. That is the case of transcription, translation and tone guard today. The skill [port-parlo-feature](../.claude/skills/port-parlo-feature/SKILL.md) has the order of work for such a port.

To see it inside Parlo before that, install it from the development folder, or build Parlo with it (`FORK.md`, "Plugins").
