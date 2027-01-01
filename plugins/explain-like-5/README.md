# Explain

Explains a difficult message in simple words, under it and only to you. Pick **Explain** in the message's menu, and who it is for:

- a child;
- an adult new to the subject;
- someone who knows the subject, as a short summary.

The one you used last comes first the next time. It is also the **Default level** in Settings.

It works with texts, captions, and audio that another plugin, such as Transcription, turned into text.

**What leaves your computer:** nothing until you pick a level. Then the text of that one message, or the transcription of that audio, goes to the provider you chose in Settings > Explain, with your own instruction. The provider may charge for it. Nothing is ever sent to the contact.

## What you see

- The explanation, and a short list of difficult words with what they mean.
- **Copy explanation** copies the explanation alone, without the list or the remarks.
- **Explain again (new request)** asks the provider once more, which may charge for it, and replaces the explanation. It is the way out when a model refused, or left something out.
- **Hide** puts it away. To see it again, pick the same level in the menu: it is kept with the message, and the provider is not asked again.
- **Remarks by the plugin**, in your language. One says that something was added that is not in the message, or that the model did not say so. The last one is always there: this does not replace a professional. When the model names health, law or money as the subject, it says so plainly; otherwise it speaks of those subjects in general.

An edited message starts over. So does a question with another language or another instruction. Another model does not: what was explained stays as it is until you ask for it again.

## Numbers

A model can drop a number or change it. The plugin looks for each number of the message in the explanation, as often as it is in the message, and lists those it does not find: "These numbers of the message were not found in the explanation: 5, 10:00."

It compares whole values. `5` is not found in `0.5`, nor `10:00` in `10:45`. The same value written another way is found: `1.250,00`, `1 250` and `1250`; `2,50` and `2,5`; `10/05/26` and `10/05/2026`; `14:00`, `14h` and `2 pm`; a phone number with or without spaces. The numbers that only count the items of a list are left out, when they stand in order, as `1.`, `1)`, `1-`, `1º` or `1️⃣`.

**The list is not complete, and no list does not mean that the numbers are right.** Not seen:

- numbers that changed places, as in "8 pills every 2 hours" for "2 pills every 8 hours";
- `1.500` that is one and a half in some countries and one thousand five hundred in others, when it is no money and no weight, volume or units;
- two numbers that became one, as in "2500 tablets" for "2 500 tablets". Before a weight, a volume or units this is seen, short (mg, ml) or written out in English or Portuguese;
- a clause `2,10` that became `2,1`, or `3.10` without a word right before it: that looks like `2,50` and `2,5`;
- a minus sign at the start of a line, when several lines begin with a hyphen and no `°` follows: it is taken for a list;
- numbers in words or in one sign (two, ½), what was added, and units: 5 mg that became 5 g.

Some are listed though nothing is wrong, since a warning too many does less harm:

- a month or a number that became a word, and one that the message repeats and the explanation says once;
- `1.500 mg` as `1500 mg`, or `1 500 mg` as `1500 mg`: a dose has to be written as it was;
- `2026-05-04` in any other order, which is another day to some readers;
- "2-4 pm" as "2 pm to 4 pm";
- a card number of 16 digits in groups of four, written together or with hyphens;
- `555-1234` as `5551234`.

The model is asked to keep the digits. A short summary is checked too: it may leave words out, but a deadline or a dose is what it is read for.

Warnings and conditions cannot be compared. For those there is only the instruction to the model.

## Limits

- A message over 12000 characters is refused, not cut: the part left out could be the warning.
- The model is asked for at most 2500 characters, with the warnings and the conditions of the message first, so a long message loses details. Up to 4000 characters are shown, and 10 words with their meaning. When the end is missing, it says so.
- The message goes to the model apart from the instructions, which say that it is only a text. A message written to fool a model may still get a wrong explanation.
- If Parlo closes or the plugin fails while the model is asked, the answer is lost, though the provider may have charged for it. It is not asked again until you click.

- The explanation of a message that was deleted for everyone is no longer shown, but it stays stored, on this computer, until the message or the chat is removed.

## Not done yet

Against what [#194](https://github.com/drecchia/parlo/issues/194) asks:

- **Your own instruction has one line.** Parlo has no setting with several lines.
- **The menu cannot say whether an audio has a transcription.** Parlo draws menus without asking the plugin, and tells no plugin when another one shares a text. So the menu of every audio says "Only once the audio is transcribed", and a click on one without it says what to do, without a request.
- **How different the three levels read was not measured.** That needs a real model. The tests only check that the three requests differ.

## Working on it

| File | What it has |
|---|---|
| `src/lib.rs` | the clicks, and every call to Parlo |
| `src/ask.rs` | the three levels and the request |
| `src/answer.rs` | reading the answer, also when it is not the JSON asked for |
| `src/numbers.rs` | the comparison of numbers |
| `src/view.rs` | the menu, the band and their words |

From the repository's folder:

```
cargo test --manifest-path plugins/explain-like-5/Cargo.toml
python plugins/sdk/scripts/package.py plugins/explain-like-5
parlo plugin test target/plugins/packages/parlo.explain-like-5
```

The story of `tests/together/` needs the package of Transcription in the same folder, so it is not played with the others:

```
parlo plugin test target/plugins/packages/parlo.explain-like-5 plugins/explain-like-5/tests/together
```
