---
name: create-parlo-plugin
description: Takes an idea to a Parlo plugin that runs in Parlo, or says which part Parlo cannot do yet. Use when someone wants Parlo (the WhatsApp client) to do something new, asks whether a plugin could do it, starts or changes a plugin, or is stuck on its manifest, permissions, handlers, bands, menus, settings, translations, stories or packaging. Also for "quero que o Parlo faça X", "cria um plugin que...", "dá para fazer um plugin para...?", "adiciona um item no menu da mensagem", "meu plugin não aparece no Parlo". To move a `feat/*` branch use port-parlo-feature; to add something Parlo itself lacks, extend-plugin-host, on the branch `feat/plugin-host`.
---

# Create a Parlo plugin

`plugins/README.md` has the steps, the commands, the story format and how to share a plugin. `docs/PLUGINS.md` is the contract (S4, D5 and so on are its sections), and `plugins/sdk/wit/plugin.wit` is all that can be called. Read them first. This skill has only what is easily missed.

Where it goes: a plugin of the user's own, in a folder outside this repository; one meant to ship with Parlo, in `plugins/<name>/` on a branch `feat/plugin-<name>` that touches nothing else. Ask when it is not clear.

## Before the code

Match each behaviour of the idea to a name in the contract. For one without a name, look in Part II of `docs/PLUGINS.md` and in `docs/specs/`, then tell the user which draft and phase bring it, and what is left of the idea today. If the main part is missing, stop and ask. Never invent a call, and never build a smaller plugin without saying so.

What acts by itself, costs money or sends data starts off, and its description says so.

## What a new instance hears first

An instance can end at any `.await`. For each one, ask what the next instance does.

- The first delivery is often not `ready`: after Parlo closed or an idle stop, it is an ordinary event or click. Any handler may be the first to find unfinished work in the records.
- Write the record of long work before you `spawn` it. The task dies with the instance.
- Decide what happens to unfinished work after a trap, an update and a close: go on, or drop it. Remove its progress line either way.
- Count how often each piece was resumed, and give up at a limit. Work that ends the instance each time would otherwise run, and be paid for, for ever. `plugins/transcription/core/src/plugin/start.rs`, on the branch `feat/plugin-transcription`, is the model.
- The same delivery can come after its work was done. Adding one to a number is then wrong, unless the record also says what was counted.

## Stories

One for each behaviour, and always these:

- a locked chat beside an open one: the open one gets its band or item, the locked one gets nothing, and no record;
- `restart = "trap"` and `restart = "close"` after the work, and with work under way if any is long;
- the setting off, a kind or chat that `when` leaves out, and the provider's failure.

## Trying it

Run every check in "Testing it" of `plugins/README.md` that this computer allows. `--profile real` and the development folder belong to the user's own Parlo, with their chats: ask before you use them, and leave **Install…** and the consent to the user. Tell them what the page will ask for.

Done when: each behaviour has a story, the package passes the checks, and your answer names what was not run. Before anyone else gets the plugin, use review-parlo-plugin.
