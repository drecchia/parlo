# Time zones

Says how far off the clock of a contact is from yours, and asks before you send a message while it is night there.

Nothing leaves your computer: the table of phone numbers and the rules of the time zones are in the plugin. Groups are left alone.

## What you see

- **Above the message box**, where the clocks differ: "It is 5 h later there (Lisbon)". Until you confirm it, it also says that it is a guess, with **Check…**.
- **When you send a text or a file at night there**, a card: "It was 03:12 in Lisbon when Parlo was about to send this." Tick **Send anyway** and press **Send**, or press **Edit** to have the text back. Edits are not held: nobody's phone rings for one.
- **In the menu of the chat**: **Time zone of this contact…**, the switch **Ask before I write at night there**, and **Ask nothing for the rest of today**, which holds for every chat until your midnight. **Ask again**, in the dialog of the time zone, ends it sooner.
- **In Settings**: when the night begins and ends, 22 and 7 by default, on the contact's clock. At 22:00 it asks, at 07:00 it no longer does. With the same hour in both it never asks.

It asks nothing where your clock and the contact's show the same time, so not in most chats with people near you, and nothing in the chat with your own number.

## Where the time zone comes from

From the phone number: the country, and the area code in Brazil, the United States, Canada and the others that begin with 1. That says where the line is from, not where the person is, so it is a guess until you press **This is right** or choose another. What you chose stays when you clear the chat.

When a number could be in several zones, the plugin does not pick one. It says that it does not know, asks nothing, and lets you set the zone. That is so for:

- most numbers of Russia, Mexico, Australia, Indonesia, the Democratic Republic of the Congo and Micronesia;
- the area codes of the United States and Canada that are really divided, such as 850 in Florida, and those that are newer than the plugin;
- a contact whose number WhatsApp hides behind a privacy id.

Where only a small part of a place has another time, as the Azores in Portugal or the Canary Islands in Spain, it guesses the rest and says so in the dialog.

The table is `src/numbers.txt` in the source. Its area codes that begin with 1 are from [libphonenumber](https://github.com/google/libphonenumber), Copyright (C) 2012 The Libphonenumber Authors, under the Apache License 2.0, and were modified. `LICENSE` has the text.

To set a zone, look for a city: "são paulo" finds `America/Sao_Paulo`. The names are in English and only large cities have one. "GMT-3" finds nothing: many places share it that change their clocks differently.

## Why it shows the difference, not the time

Parlo draws what a plugin gave it until the plugin gives something else. "03:12 there" would have to be drawn again every minute, and would be wrong after the computer slept. The difference stays true, and changes a few times a year.

So nothing on the screen says what the time is *now*. The card and the dialog say what it was at a moment they name. Every half hour the plugin compares the difference of the chats it drew, all at once, and draws again those that changed: every change to and from daylight saving time falls on a half hour, and a test checks that. It looks at the time zone of the computer too, so that the difference follows you when you travel, within the hour.

## Not done yet

| Asked for in [#204](https://github.com/drecchia/parlo/issues/204) | Instead | Missing in Parlo |
|---|---|---|
| "03:12 there", kept right | the difference; the time itself in the dialog and on the card | a text that Parlo itself keeps at the time of a zone |
| in the header of the chat | above the message box | a text in the header: a plugin can only put an icon there, with a tip |
| one click on **Send anyway** | a tick and **Send**, as Parlo's card asks for everything that stops a message | |

Also good to know:

- It asks for each message, also in the middle of a conversation at night. That is what the two ways of turning it off are for.
- "The time zone of this contact is not known" goes at once with its own button, **Never ask here**. With the switch in the menu it goes when Parlo starts again, since Parlo does not tell a plugin of a switch used there. Turned on again in the menu, it comes back with the next message you send there.
- When Parlo cannot name the time zone of this computer, it tells the plugin UTC, which looks the same as a computer that is set to UTC. The difference is then wrong, so on such a computer it asks at night also where the clocks seem to agree.
- If the plugin fails, the message goes, and Parlo says above the message box that it was not checked.
- The rules of the time zones are those of the day the plugin was built. When a country changes them, it takes a new version of the plugin.

## Working on it

`src/zone.rs` decides, `src/view.rs` has what is shown, and `src/lib.rs` answers Parlo. From the repository's folder:

```
cargo test --manifest-path plugins/time-zones/Cargo.toml
python plugins/sdk/scripts/package.py plugins/time-zones
parlo plugin test target/plugins/packages/parlo.time-zones
```

The stories of `tests/` need a computer that does not share the time of Japan or India, whose numbers they use: there, play them with `TZ=UTC`. Those in `tests/from-brazil/` have the differences in them, so they need the time zone they were written in, and `daylight.toml` also the season it names:

```
TZ=America/Sao_Paulo parlo plugin test target/plugins/packages/parlo.time-zones plugins/time-zones/tests/from-brazil
```
