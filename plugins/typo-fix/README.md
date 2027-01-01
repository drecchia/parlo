# Typo fix

Fixes typing mistakes in what you write before it is sent, through a provider you choose, and shows you what it changed. It corrects, it does not rewrite: your words, your slang, your capitals and your punctuation stay as you typed them.

It is off until you turn it on, in every chat (Settings > Typo fix) or in one (the chat's menu).

**What leaves your computer:** each text you send in those chats goes to your provider, which may charge for it. That includes the names in it, numbers written in words, text in single quotes, and **any password or code without a digit**, which looks like any other word. Names and slang of the message are also repeated in the request, as words to leave alone.

## What you see

- **It asks, unless you say otherwise.** The fixed text waits above the message box with the changes marked. **Send fixed** sends it, **Send original** sends what you wrote. Parlo's own **Edit** gives you back what you wrote, and **Delete** drops it.
- **Do not fix**, beside a change, puts the word back and adds it to **Words to leave alone**.
- **Add missing accents without asking**, for every chat or for one, sends a text at once when all it lacked was the accents of words on a short list: "voce nao viu" leaves as "você não viu". Any other change holds the whole text, those words included, so that you see it first. Where the list comes from is below.
- A message that was sent fixed has "Typing fixed. See what you wrote" under it. One click shows the original.
- While a fixed text waits, the next one you send in that chat is given back, so that messages do not change places. An edit is not held back.
- Edits and captions are fixed too.

## What never changes

A model cannot be trusted to change only the typing, so the plugin does not trust it.

**Before it asks,** links, e-mails, numbers written in digits, anything else with a digit, paths, `@mentions`, `#tags`, emoticons, text in double quotes, quoted lines (`>`) and text between backticks are replaced by marks. Those do not leave your computer, and are put back from your text, never from the answer.

**When the answer comes,** it is compared with your text word by word:

- Every mark, emoji, line break and sign of markup has to be where it was, and every word has to be the same word spelled otherwise, split or joined. If one is not, **the whole answer is thrown away** and your text goes as you wrote it.
- Changes in slang and short forms ("vc", "blz", "kkk", "gonna", "mermo"), in drawn out words ("siiim"), in names and in your own words are put back.
- So are capitals, and punctuation that was added or removed. Only the spaces around punctuation are fixed, as in "bem ,sim".

A word with a capital inside a sentence is taken for a name. At the start of a sentence, or in small letters, a name looks like any other word, and a change in it always asks. Write such names in **Words to leave alone**. That holds for "Nao" too: inside a sentence it stays as you wrote it, and so does "NAO", unless the whole text is in capitals.

### What may leave without asking

`core/src/pairs.rs` has the 147 words, such as "não", "você", "também", "reunião" and "disponível". Each is very common, and without its accents is no other word in Portuguese or English. They were picked by hand and looked up, without accents, in:

- the words and the conjugations of [fserb/pt-br](https://github.com/fserb/pt-br) (MIT) and the words of [dwyl/english-words](https://github.com/dwyl/english-words) (Unlicense). `core/tests/other_words.txt` has all the forms these two hold against a word, and a test fails when one of them is on the list;
- once, by hand, another list of Portuguese words, common words of English and Spanish films, and the given names of the Brazilian census.

So "ate", "esta", "ja", "so", "rapido" and "proximo" ask: each is a word as it stands, in one of the two languages or in those lists. Four are kept in spite of a list: "voce", which English has only in "sotto voce"; "voces", which is Spanish for "voices"; and "nao" and "irmao", which the census has as names. A word in capitals asks too, other than "NAO" at the start of a sentence or in a text all in capitals.

## When it cannot answer

Your text goes as you wrote it (`on-error = "pass"`). A typing mistake is a small harm, and a message that does not leave is a greater one. This holds for a provider that fails, for 8 seconds without an answer, for an answer that was thrown away, for a text over 2000 characters and for a missing provider. Nothing is hidden: Parlo writes "Not checked by Typo fix since 10:12" above the message box, with the reason, until a text is looked at again.

You do not have to wait for it either: **Send original** is there while the model is asked. If Parlo closes in that moment, the text waits for you, since nothing is sent because Parlo started.

In a chat your phone locked, nothing is looked at unless you include locked chats for this plugin.

## With Translation and Tone guard

Settings > Plugins has the order in which plugins change a text.

- **Put Typo fix above Translation.** Your mistakes are fixed first, and the translation is made from the fixed text. Until you move one, Parlo goes by their ids, which puts Translation first: then Typo fix looks at the translation, and your provider is paid to correct a model. Parlo does not tell a plugin whether another one changed the text before it, so there too the words on the list can leave without asking, where you chose that.
- **Tone guard always comes after both**, and judges the text that would leave.
- Each asks on the same card, one after the other. With both asking, a message takes two clicks.
- When Typo fix fails, the others still do their part.

What you wrote is shown under the message by each plugin that changed it. Where Typo fix came after another one, it says "Typing fixed, after another plugin". Where Translation came last, only Translation shows it.

## Not in this version

Against what [#215](https://github.com/drecchia/parlo/issues/215) asks:

- **The rate of fixed sentences is not recorded.** It needs a real model and a key. `core/tests/sentences.json` has the set, in Portuguese and English, and this asks a provider for it, with the plugin's own request, time limit and checks:

  ```
  PROVIDER_KEY=... cargo run --example rate -- https://openrouter.ai/api/v1 <model>
  ```

- **Agreement only where a word keeps its letters**, as in "os menino" or "casa bonito". "Eles foi" needs another word, and code cannot tell that from a rewrite.
- **Automatic mode is narrower than asked.** The ticket lets a plain correction leave by itself. Code cannot tell a plain one from "junho" that became "julho", so only the words of the list do, in Portuguese alone.
- **The dictionary is a text**, not a list: only the user can fill a setting of type `list@1`, so **Do not fix** could not add to it. A change that joins two words has no such button.
- **On everywhere means everywhere.** A chat cannot be left out while the switch for every chat is on; that is how Parlo's `overrides` works.

## Working on it

`core/` has every decision and is tested natively; `component/` only makes the calls. From the repository's folder:

```
cargo test --manifest-path plugins/typo-fix/Cargo.toml
python plugins/sdk/scripts/package.py plugins/typo-fix
parlo plugin test target/plugins/packages/parlo.typo-fix
```

The stories of `tests/together/` need the packages of Translation and Tone guard in the same folder, so they are not played with the others:

```
parlo plugin test target/plugins/packages/parlo.typo-fix plugins/typo-fix/tests/together
```
