# Calculator

Does a quick calculation in the message box. Type `=1250*0,9`, press Enter, and the box holds `1.125,00`. Press Enter again to send it, or change it first. Nothing is sent by itself.

The plugin is off until you allow it. It uses no model and no network, and keeps nothing. Parlo hands it each text you send, in the chats where it is on, and it looks only at those that begin with the symbol.

## What it reads

| You type | You get, in Portuguese | In English |
|---|---|---|
| `=1250*0,9` | 1.125,00 | 1,125.00 |
| `=1250-10%` | 1.125 | 1,125 |
| `=15% of 800` or `=15% de 800` | 120 | 120 |
| `=R$ 1.250,00 * 3` | R$ 3.750,00 | R$ 3,750.00 |
| `=(2+3)^2/4` | 6,25 | 6.25 |

- **Signs:** `+ - * / ^`, parentheses, and also `× ÷ −`. `-2^2` is -4, and `2^3^2` is 512. An exponent has to be a whole number.
- **Percentages:** added or taken away, they are of what stands before: `=100+10%+10%` is 121. Anywhere else, 10% is 0.1.
- **Money:** `R$`, `US$`, `$`, `€` and `£`, before the number. `=R$ 100 + 50` is R$ 150. `=R$ -5+10` works too. Two different currencies, or money times money, are no calculation.
- **Amounts** are fractions of whole numbers, so nothing is lost on the way. Only the result is rounded, halves away from zero.
- **Decimals:** the result has as many as the setting says. Whole numbers that give a whole number have none, unless it is money.
- **Small results** never become `0,00`. Where rounding would leave only zeros, the result has its first two digits other than those zeros: `=0,004*1` is `0,004`, and `=1/300` is `0,0033`.

Anything else that begins with `=` is sent as you wrote it: `=)`, `=5`, an unfinished calculation, a division by zero. So is one with a number that begins with a needless zero, as the dates `=01/02/2027` and `=10/02/2027` do.

It is also sent as you wrote it past these limits:

- 256 bytes of text, 32 levels of parentheses or 40 digits in a number;
- an exponent over 1000, or a result with more than some 300 digits before the point, or zeros after it;
- on the way to the result, an amount of over 65,536 bits, counting both whole numbers of its fraction. Compound interest over 360 months takes some 10,000 with a rate such as 1.0079, and 14,400 with six decimals. The instalment of such a loan takes about twice that.

Edits and captions are never looked at.

## Comma or point

Numbers are written as in the language of Parlo's window. Most are read alike in any language: `0,9`, `0.9`, `1.250,00`, `1,250.00`.

Only one point or comma with three digits after it, as in `1.250`, can be read in two ways:

- Another number in the calculation that reads only one way decides, wherever it stands. In `=R$ 1.250 * 0,9` the comma is for decimals, so the point is for thousands, in any language.
- Without one, or when two of them disagree, the language decides.

Then **the whole calculation goes in the box** whatever the setting says, so you see how it was read: `=1.250*2` gives `1250 × 2 = 2.500` in Portuguese and `1.250 × 2 = 2.50` in English.

The plugin knows the signs of every language Parlo has. For Turkish, Indonesian, Javanese, Sundanese, Dutch, Polish, Czech, Arabic and Hebrew, though, Parlo tells plugins that its window is in English today. So in the first seven numbers come out as `1,250.50`, and `1.250` is 1.25 unless another number says otherwise.

## Settings

- **What goes in the message box:** only the result, or `1250 × 0,9 = 1.125,00`.
- **Decimal places:** 0 to 10, 2 at first.
- **Symbol that opens a calculation:** `=`, `==`, `#` or `;`. It is a short list so that no result can begin with one: it would be calculated again and never leave.

## When the result cannot go in

Parlo gives back what you typed, and the plugin then writes the result over it, only if it is still there.

- **Something else is in the message box**, or you opened another chat meanwhile: the calculation waits on Parlo's card above the message box of its chat. The card says what the result is. **Edit** gives back the calculation once the box is empty, and Enter calculates it again. **Delete** drops it. What you were typing stays as it is.
- **The plugin fails after the send was stopped:** what you typed stays in the box. Press Enter again.
- **The plugin cannot look at the text at all,** since it failed twice in a row, took over 5 seconds or was suspended after several failures: **the calculation is sent as you wrote it**, and Parlo says above the message box that it was not checked. The other choice would hold every message you write.
- **In a chat your phone locked,** nothing is calculated unless you include locked chats for this plugin. The text is sent as you wrote it.

Another plugin that changes a text before this one can also keep the result out. Keep Calculator above the others in Settings > Plugins.

To send a calculation as a text, begin with something else, as in `1+1`.

## Not done yet

Against what [#226](https://github.com/drecchia/parlo/issues/226) asks:

- **`=0,1+0,2` gives `0,30`**, and not `0,3`. The ticket also asks for `1.125,00`, and the decimal places are fixed for that. With one decimal place it is `0,3`.
- **The result while you type.** Parlo tells a plugin nothing of what is typed until Enter, so there is no suggestion to pick.
- **The language of the system.** Parlo tells a plugin the language of its window, which may be another.
- **A note beside the box on how a number was read.** There is no such place while you type, so the calculation itself shows it.
- **The cursor at the end.** Parlo leaves it where it was when a plugin writes in the box.

Also left out:

- `=+5*2`, `=1 250*3` with an ordinary space and `=10 €*2` are sent as you wrote them.
- A date without a zero in front, such as `=10/12/2026`, and a range such as `=10-12` are calculations.
- `=200+10%*3` is 200.30: the percentage is multiplied first, and is then no percentage any more.

## Working on it

`src/calc.rs`, `src/number.rs` and `src/fraction.rs` have every decision and call nothing of Parlo. `src/lib.rs` has the calls. From the repository's folder:

```
cargo test --manifest-path plugins/calc/Cargo.toml
python plugins/sdk/scripts/package.py plugins/calc
parlo plugin test target/plugins/packages/parlo.calc
```

The stories run in English, so Portuguese is tested in `src/calc/tests.rs`. No story can play a chat that is not open: Parlo's code treats it as a box in use, which `tests/box-in-use.toml` plays.
