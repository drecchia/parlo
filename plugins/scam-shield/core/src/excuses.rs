//! What a message says that it does not ask, or that nobody should do.
//!
//! "We never ask for your password" is a bank's line, and a thief's too, with the
//! request right beside it. So an excuse takes away the one verb it governs, and
//! nothing else. Where it is not plain which verb that is, the request may still
//! be one.

use crate::words::{Sentence, Word, has_any};

/// The sentences with the verbs that an excuse governs taken out.
pub struct Heard {
    /// Without those that may be governed too.
    pub surely: Vec<Sentence>,
    /// With those.
    pub perhaps: Vec<Sentence>,
    /// The same in one piece, where there is an excuse: one may stand in the middle
    /// of a request.
    pub whole: Option<Sentence>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Governed {
    Surely,
    Perhaps,
}

const NEVER: &[&str] = &["nao|nunca|jamais|never|dont|not|wont"];
/// "Em hipótese alguma", "sob nenhuma circunstância".
const IN_NO_CASE: &[&str] = &[
    "em|sob|de +hipotese|circunstancia|forma|modo +alguma|nenhuma|algum|nenhum",
    "em|sob|de +nenhuma|nenhum +hipotese|circunstancia|forma|modo",
    "under +no|any +circumstances",
];
/// "I made the Pix already."
const DONE: &[&str] = &["ja +fiz|mandei|paguei|transferi|enviei"];
/// Words that may stand between "never" and its verb.
const BETWEEN: &[&str] = &["o|a|os|as|lhe|se|mais|ever|please|deve|devem|pode|podem|should|must"];
const ME: &[&str] = &["me|te|nos"];
const ASKS: &[&str] = &[
    "pede|pedem|pedimos|pediu|pedir|pedindo|solicit*|preciso|precisa|precisam|ask|asks|asking|request|requests|need",
];
/// The verbs that requests are made with.
const REQUESTS: &[&str] = &[
    "faz|faca|faco|facam|fazer|manda|mande|mandem|mandar|envia|envie|enviem|enviar|passa|passe|passem|passar|fala|fale|falar|diz|diga|digam|dizer|informa|informe|informem|informar|encaminh*|repass*|confirma|confirme|confirmem|confirmar|digite|responda|transfere|transfira|transfiram|transferir|deposita|deposite|depositem|depositar|paga|pague|paguem|pagar|quite|quita|quitar|compartilh*|divulg*|fornec*|forneca|mostre|instal*|baixe|baixar|atualize",
    "send|tell|give|forward|read|share|provide|reply|pay|transfer|wire|lend|buy|enter|disclose|install|confirm",
];

fn is(word: Option<&Word>, words: &[&str]) -> bool {
    word.is_some_and(|word| has_any(std::slice::from_ref(word), words))
}

pub fn hear(all: &[Sentence]) -> Heard {
    let mut heard = Heard {
        surely: all.to_vec(),
        perhaps: all.to_vec(),
        whole: None,
    };
    let mut excused = false;
    for (at, sentence) in all.iter().enumerate() {
        let governed = governed(sentence);
        for (word, how) in governed.iter().copied() {
            excused = true;
            heard.surely[at][word].mute();
            if how == Governed::Surely {
                heard.perhaps[at][word].mute();
            }
        }
        for word in objects(sentence, &governed) {
            heard.surely[at][word].mute();
            heard.perhaps[at][word].mute();
        }
        for word in 0..sentence.len() {
            let rest = &sentence[word..];
            let begins = is(rest.first(), NEVER)
                || is_whole(rest.get(..3).unwrap_or_default())
                || has_any(rest.get(..2).unwrap_or_default(), DONE);
            if begins {
                excused = true;
                heard.surely[at][word].excuse = true;
                heard.perhaps[at][word].excuse = true;
            }
        }
    }
    if excused {
        heard.whole = Some(heard.perhaps.concat());
    }
    heard
}

/// The things that an excuse speaks of, and no request of the same sentence:
/// "nunca pedimos senha, código ou dados", "don't share your card number".
fn objects(sentence: &[Word], governed: &[(usize, Governed)]) -> Vec<usize> {
    const THINGS: &[&str] = &[
        "senha|senhas|codigo|codigos|token|dados|pix|transferencia|transferencias|dinheiro|cvv|cartao|numero|cpf|informacoes|password|passwords|passcode|code|codes|pin|cvv|ssn|card|bank|number|details|money",
    ];
    const OF: &[&str] = &["a|o|as|os|sua|seu|suas|seus|for|your|the|any"];
    const LINKS: &[&str] = &["nem|ou|e|or|nor"];
    let mut found = Vec::new();
    for at in 0..sentence.len() {
        let before = &sentence[at.saturating_sub(4)..at];
        let never = before.iter().any(|word| is(Some(word), NEVER))
            && !before.iter().any(|word| word.comma);
        let asks = never && is(sentence.get(at), ASKS);
        if !asks && !governed.contains(&(at, Governed::Surely)) {
            continue;
        }
        // After a comma a thing is one of a list only if the list ends as one.
        let (mut listed, mut linked, mut next) = (Vec::new(), true, at + 1);
        loop {
            while is(sentence.get(next), OF) {
                next += 1;
            }
            if !is(sentence.get(next), THINGS) {
                break;
            }
            listed.push(next);
            if linked {
                found.append(&mut listed);
            }
            // "Card number" is one thing.
            if sentence[next..].len() > 1
                && has_any(
                    &sentence[next..next + 2],
                    &["card|bank +number|details|pin|password|code"],
                )
            {
                next += 1;
                found.push(next);
            }
            linked = is(sentence.get(next + 1), LINKS);
            if !linked && !sentence[next].comma {
                break;
            }
            next += 1 + usize::from(linked);
        }
    }
    found
}

/// The verbs of requests that an excuse of the sentence governs.
fn governed(sentence: &[Word]) -> Vec<(usize, Governed)> {
    let mut found = Vec::new();
    for at in 0..sentence.len() {
        let rest = &sentence[at..];
        let long = is_whole(rest.get(..3).unwrap_or_default());
        let next = if is(rest.first(), NEVER) {
            at + 1
        } else if long && at == 0 {
            // Later in a sentence it belongs to what stands before it.
            3
        } else {
            continue;
        };
        let mut how = Governed::Surely;
        let mut verb = next;
        // "Nunca, em hipótese alguma, informe"
        let mut apart = sentence[next - 1].comma;
        if is_whole(sentence.get(next..next + 3).unwrap_or_default()) {
            verb = next + 3;
            apart |= sentence[verb - 1].comma;
        }
        if apart {
            how = Governed::Perhaps;
        }
        while is(sentence.get(verb), BETWEEN) && !sentence[verb].comma {
            verb += 1;
        }
        if is(sentence.get(verb), ME) {
            // "Nunca, me manda o código": nobody forbids what they ask for.
            if apart {
                continue;
            }
            verb += 1;
            // "Não me faz um pix?" asks for one.
            let asks = sentence
                .get(verb + 1)
                .is_some_and(|next| has_any(std::slice::from_ref(next), &["um|uma|uns|#|r$"]));
            if asks {
                how = Governed::Perhaps;
            }
        }
        // "Nunca ligamos pedindo para transferir": the asking comes a little later.
        let asks = (verb..sentence.len().min(verb + 4))
            .take_while(|at| {
                let goes_on = !is(sentence.get(*at), &["mas|porem|but|so|por"]);
                goes_on && (*at == verb || !sentence[at - 1].comma)
            })
            .find(|at| is(sentence.get(*at), ASKS));
        if let Some(asks) = asks {
            if let Some((first, asked)) = asked_for(sentence, asks) {
                found.push((first, asked));
                // "... informar a senha ou instalar": a list of the same, perhaps.
                let infinitives = (first + 1..sentence.len()).filter(|at| {
                    is(sentence.get(*at), REQUESTS) && sentence[*at].fold.ends_with('r')
                });
                found.extend(infinitives.map(|at| (at, Governed::Perhaps)));
            }
            continue;
        }
        if !is(sentence.get(verb), REQUESTS) {
            continue;
        }
        found.push((verb, how));
        // "Não passe nem informe", "não passe, informe ou envie"
        let mut last = verb;
        loop {
            let linked = is(sentence.get(last + 1), &["ou|nem|or|nor"]) && !sentence[last].comma;
            if linked && is(sentence.get(last + 2), REQUESTS) {
                last += 2;
                found.push((last, how));
            } else if sentence[last].comma
                && is(sentence.get(last + 1), REQUESTS)
                && is(sentence.get(last + 2), &["ou|nem|or|nor"])
            {
                last += 1;
                how = Governed::Perhaps;
                found.push((last, how));
            } else {
                break;
            }
        }
    }
    found
}

fn is_whole(words: &[Word]) -> bool {
    has_any(words, IN_NO_CASE)
}

/// The verb of what is not asked for: "não pede que você informe", "não precisa
/// mandar", "never ask you to send".
fn asked_for(sentence: &[Word], asks: usize) -> Option<(usize, Governed)> {
    let of = |at: usize| sentence.get(at).filter(|_| !sentence[at - 1].comma);
    let mut at = asks + 1;
    while is(of(at), &["que|voce|vc|voces|para|pra|you|to|o|cliente"]) {
        at += 1;
    }
    let me = is(of(at), ME);
    at += usize::from(me);
    let how = match me {
        true => Governed::Perhaps,
        false => Governed::Surely,
    };
    is(of(at), REQUESTS).then_some((at, how))
}
