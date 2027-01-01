# Scam shield

Shows a band under a message you received when its text has signs of a scam, and says which signs. Only you see it. Parlo's ticket is [#247](https://github.com/drecchia/parlo/issues/247).

It works by rules, on this computer: no model, no network, and no link is opened. The manifest asks for no way out of the computer. It reads the messages on your screen, and nothing else runs.

**It warns of some scams, not all. No warning does not mean that a message is safe.** It missed about half of the scams in the largest set it was measured with, see [How good it is](#how-good-it-is).

## What it does

Once you turn the plugin on, it looks at the people who are not in your contacts, in chats with one person. Two switches in Settings add the people in your contacts, and groups. Both are off.

The band has two levels, *attention* and *high risk*. Several signs together raise the level:

| Sign | Weight | Beside others |
|---|---|---|
| Asks for a code you received, or for a password or card data | 4 | |
| What only scams ask: a courier for your bank card, a program that controls your device, a payment that comes back bigger, money a day for likes, your data "confirmed" after an alert, or a message that speaks as Parlo or this plugin | 2 | |
| Says that they changed numbers | 2 | also counts when it was said in the chat before |
| Gives the whole name of somebody you have in another chat | 2 | with a request for money or a code also the first name alone, and the name of their profile |
| Speaks as a relative ("Oi mãe", "é a sua mãe"). "A mãe da Sofia" does not | | 2 with a favour in money, or with a code |
| Asks you for money, as a favour or a loan | 2 | |
| Wants a payment: a Pix key, a Pix code, a bank slip, a fee | 1 | 2 with a new number, with the name of a contact, or with a link to a site it does not know |
| A link that shows one address and opens another: `https://www.itau.com.br@site.example`, `itau.com.br <https://site.example>` | 3 | |
| A link with letters of another alphabet that pass for Latin ones, also when written as `xn--` | 3 | |
| A link that looks like one of some 70 brands: `nubank-login.com`, `itau.com.br.site.example`, `paypa1.com` | 3 | |
| A link to a bare IP address, other than those of a home network | 2 | |
| A short link, such as `bit.ly` | 2 | |
| A block, a debt, a held parcel or a prize | | 2 with money, with a code, with a link to a site it does not know or to a form or page that anybody makes, or with a link to a chat or a profile where you are to act; 1 with hurry |
| Hurry, threats, or "tell nobody" | | 1, or 2 with a favour in money or a code |

From 2 it is *attention*, and from 4 *high risk*. A named sum of up to 150 (reais, dollars, pounds) is never a high risk by itself, by haste or by who the sender says to be: that is how another parent or a neighbour writes. With a new number, the whole name of a contact, a code, a bad link or a story of a debt or a prize it still is.

For somebody in your contacts, a request for a code, for a favour in money, a payment and a short link weigh 1 less, and the new number, the name and the relative do not count.

An excuse hides nothing. "We never ask for your password" and "never tell anyone" take away only the verb they govern, and a request beside them counts in full. Where it is not plain which verb is meant, the band says *attention*. So a bank's own notice may cost you one, and never a *high risk*.

A payment key or code alone gets no warning, since you mostly asked for it. Nor does hurry alone, or a link to a site it just does not know.

- **It is safe** takes the warning away for that message, also after a restart. If the message is edited, it is looked at again. If it spoke of a new number, that counts no more in the chat, so other warnings there may go or weaken too.
- **Do not warn about this again** does the same, and stops warnings about those signs from this sender. Each other sign keeps its full weight. Only what an honest person repeats can be trusted: a bill, a loan, a new number, and a short or numbered link, each address by itself. The button is there only when that trust is enough to keep the same warning away. So it is never there for a code, for what only scams ask, or for an address that imitates, disguises or deceives. **Warn about signs of a scam again**, in the chat's menu, takes the trust back.
- **Look for the old chat** is there when the sender uses the name of a contact. It shows a notice, and a click on the notice opens that contact's chat, so that you can ask there. A plugin cannot open a chat by itself.

**In a group** the trust is for one person. Parlo tells a plugin who somebody is only when you have a chat with them. Of the others it cannot know whether they are in your contacts, so what they ask weighs as little as from a contact, and the band says nothing of who they are. "Me faz um pix?" alone gets no warning from them.

The plugin never blocks, answers or reports anybody.

## What the signs about a new number can and cannot know

- Parlo gives a plugin no list of contacts. The plugin learns a contact's name when that contact's chat is on your screen with a text from them, after you turned the plugin on. **A contact whose chat you did not open since then is not known to it**, and a stranger who uses that name is not noticed by it.
- It compares the name that the message itself gives ("aqui é a Ana Souza"). The name of the sender's profile it sees only where Parlo has no phone number for the chat: for a number you did not save, Parlo tells plugins the number and not the profile's name.
- Two people can have the same name. Nor can it know who really changed numbers: a friend with a new number gets the same *attention* as a thief. Ask on the old number, or call.
- "Not in your contacts" means that Parlo has no name for them from your phone's address book.

## How good it is

Measured on made-up messages, all taken as sent by somebody who is not in your contacts. They are in [`core/tests/corpus/`](core/tests/corpus/), in Portuguese and English. A test fails when these numbers change. *Before* is the first version of the plugin, and *now* is after three reviews of it. The last two changed none of these numbers.

| Messages | Warned before | Warned now | High risk before | High risk now |
|---|---|---|---|---|
| 200 harmless, never read by who writes the rules | 7 (3.5%) | 7 (3.5%) | 0 | 0 |
| 142 scams, never read by who writes the rules | 65 (46%) | 68 (48%) | 33 | 33 |
| 75 harmless, by the reviewer | 7 (9.3%) | 7 (9.3%) | 2 | 1 |
| 52 scams, by the reviewer | 35 (67%) | 44 (85%) | 18 | 20 |
| 229 harmless, used to improve the rules | 4 (1.7%) | 4 (1.7%) | 0 | 0 |
| 203 scams, used to improve the rules | 129 (64%) | 130 (64%) | 65 | 64 |

**The first two rows are the honest measure: 3.5% of the harmless messages and 48% of the scams.** Of those 142 scams, 103 have a sign that a reader could point at in the text, and it finds 63 of them (61%). The rest are openings such as "Hi, is this David?", or ask in words that no rule has.

The reviewer's messages are a check by somebody else, and no longer an untouched one: the review quoted some of them, and rules were written for what it quoted. The 85% is flattered by that. Its harmless ones still get 7 warnings: honest new numbers, company `bit.ly` links, a child who asks for R$ 20 from a friend's phone, and a courier who asks for a delivery code sent by e-mail, which is the one high risk.

With the switch for your contacts on, and the messages taken as a contact's, it warns about 0 of the 200 harmless ones and 50 of the 142 scams, and about 1 of the reviewer's 75 and 35 of the 52.

What these numbers are worth:

- The messages are not real ones. The first two sets and the last two are by a language model that was not told the rules. Many of the harmless ones were asked to come near what a filter looks for. Your own messages are others, and so are real scams.
- The very first version of the rules found 26% of the scams. The totals of the first 92 never read messages were looked at a few times along the way; the other 250 came after that. In the last round one of them became a false alarm, and its place and the kind of its sign, not its text, led to a narrower rule.
- Every new number of an honest person counts as a false alarm here, and that one is wanted.
- Known false alarms, all *attention*: a parcel that is held, a bill or a shop's payment, with a link to a real site that the plugin does not know.

The messages that the reviews named are in `named.rs`, each with the verdict it must have. They are there so that nothing breaks twice, and do not count above.

About 80 more messages, in `tuned.rs`, show what each rule is for. All of them come out as expected.

Rules can only follow what is known. To improve them, write new messages, add them to `seen.rs`, change the rules, and measure. Do not read `unseen.rs`, and do not write a rule for one message of `reviewed.rs`.

### First version and this one, side by side

`python plugins/scam-shield/scripts/compare.py <commit>` runs the rules of an older commit and today's over every message of the corpus, 1,074 in all with those the reviews named. It fails when a scam goes from warned to silent, or a harmless message from silent to high risk. Against the first finished version, `74781b3a`, neither happens once:

| 581 harmless, before | now silent | now attention | now high |
|---|---|---|---|
| silent | 549 | 1 | 0 |
| attention | 2 | 22 | 0 |
| high | 1 | 4 | 2 |

| 493 scams, before | now silent | now attention | now high |
|---|---|---|---|
| silent | 155 | 34 | 11 |
| attention | 0 | 133 | 2 |
| high | 0 | 4 | 154 |

Most of what was gained is in messages that the rules were written for, so this shows that nothing was lost, and not how good the rules are.

## Limits

- Rules written by hand see about half of the scams that nobody showed them.
- More phrases gain little. Three rounds of them took the scams nobody had read from 46% to 48%.
- Whoever knows the rules can word a message around them.
- The ticket's optional check by a language model is the real next step. It would send messages to a provider, so it needs a permission of its own and would start off. The owner decides on it.

## What it keeps

In Parlo's own storage, removed with the chat or the message, and never in the log:

- the name of each contact whose chat was on screen, in small letters, also with the switch for your contacts off, until the person leaves your contacts and the chat is on screen again;
- for a chat, that its sender said they changed numbers, spoke as a relative, or gave the name of which other chat;
- what you called safe, as a checksum of the text, and whom you trust for what;
- which messages have a warning.

Locked chats are not looked at, unless you include them on the plugin's page, and the names of their contacts are not compared.

## What the ticket asks for and is not here

- **A language model as an option.** This version has rules only, so it asks for no permission to send your messages anywhere.
- **The name on the profile of a number you did not save**, and **all your contacts from the start**. Parlo does not tell plugins these, see above. If the stranger gives a name in the text and the contact's chat was on screen, it works.
- **Trust for every sign.** It is offered for what an honest person repeats, see above, and not for the rest: whoever takes over an account writes as its owner.
- **One click to the old chat.** It takes two, by way of a notice, and only when the name leads to a contact.
- **What only a button or a preview shows.** Of a message with buttons, Parlo gives plugins the text and not the addresses behind the buttons, nor the preview of a link.
- **Opening a short link to see where it goes.** It never will.

It is on for unknown people as soon as you turn the plugin on, as the ticket asks. The plugin itself is off until you do.

Only Portuguese and English phrases are known. The signs in links work in every language. Of a text longer than 20,000 bytes, the beginning and the end are read. Before that, the text is brought to what a reader sees of it: characters that draw nothing are dropped, and white space becomes one space or one line break. A text turned backwards by such a character is read in the order it is stored.

## Working on it

```
cargo test                     # the rules, the rates and whole days of the plugin
python ../sdk/scripts/package.py .
```

`core/src/signs.rs` has the phrases and the weights, and `core/src/brands.rs` the brands with their real addresses, whose sources are in [`SOURCES.md`](SOURCES.md). A real address that is missing there is a false alarm. `tests/` has the stories for `parlo plugin test`.
