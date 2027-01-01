//! Made-up messages, with what the plugin should say of each, and how often it
//! does. The README gives these numbers: a change here is a change there.

mod named;
mod reviewed;
mod seen;
mod tuned;
mod unseen;

use Expect::{Attention, High, Quiet};
use scam_shield_core::signs::{self, Level, Sender, Who};

/// What a message of somebody who is not in the contacts should get.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Expect {
    Quiet,
    Attention,
    High,
}

pub type Line = (&'static str, Expect);

fn got(text: &str, saved: bool) -> Expect {
    let sender = Sender {
        who: if saved { Who::Saved } else { Who::Stranger },
        ..Sender::default()
    };
    match signs::judge(&signs::read(text), sender, &[]) {
        None => Quiet,
        Some(warning) if warning.level == Level::Attention => Attention,
        Some(_) => High,
    }
}

#[test]
fn what_the_rules_were_written_for_comes_out_as_expected() {
    let wrong: Vec<_> = tuned::HARMLESS
        .iter()
        .chain(tuned::HARMFUL)
        .filter(|(text, expected)| got(text, false) != *expected)
        .map(|(text, expected)| (got(text, false), *expected, *text))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// How often messages get each level.
#[derive(Debug, PartialEq, Eq)]
struct Measure {
    quiet: usize,
    attention: usize,
    high: usize,
    /// Of those that get nothing, the ones with a sign that a reader could
    /// point at.
    missed: usize,
}

fn measure(lines: &[Line], saved: bool) -> Measure {
    let count = |level| {
        let of_level = |(text, _): &&Line| got(text, saved) == level;
        lines.iter().filter(of_level).count()
    };
    let missed = |(text, expected): &&Line| *expected != Quiet && got(text, saved) == Quiet;
    Measure {
        quiet: count(Quiet),
        attention: count(Attention),
        high: count(High),
        missed: lines.iter().filter(missed).count(),
    }
}

fn of(quiet: usize, attention: usize, high: usize, missed: usize) -> Measure {
    Measure {
        quiet,
        attention,
        high,
        missed,
    }
}

/// The table of the README. A better rule changes it, and so does a worse one.
#[test]
fn the_rates_are_those_of_the_readme() {
    assert_eq!(measure(unseen::HARMLESS, false), of(193, 7, 0, 1));
    assert_eq!(measure(unseen::HARMFUL, false), of(74, 35, 33, 40));
    assert_eq!(measure(reviewed::HARMLESS, false), of(68, 6, 1, 0));
    assert_eq!(measure(reviewed::HARMFUL, false), of(8, 24, 20, 8));
    assert_eq!(measure(seen::HARMLESS, false), of(225, 4, 0, 1));
    assert_eq!(measure(seen::HARMFUL, false), of(73, 66, 64, 38));
    // Of somebody in the contacts, with the setting for that on.
    assert_eq!(measure(unseen::HARMLESS, true), of(200, 0, 0, 4));
    assert_eq!(measure(unseen::HARMFUL, true), of(92, 33, 17, 56));
    assert_eq!(measure(reviewed::HARMLESS, true), of(74, 1, 0, 0));
    assert_eq!(measure(reviewed::HARMFUL, true), of(17, 28, 7, 17));
}

#[test]
fn what_a_review_named_keeps_its_verdict() {
    let wrong: Vec<_> = named::HARMLESS
        .iter()
        .chain(named::HARMFUL)
        .filter(|(text, expected)| got(text, false) != *expected)
        .map(|(text, expected)| (got(text, false), *expected, *text))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The first and the last of each range of what Unicode calls
/// `Default_Ignorable_Code_Point`, the controls, and the blank of Braille.
const INVISIBLE: [(u32, u32); 23] = [
    (0xad, 0xad),
    (0x34f, 0x34f),
    (0x61c, 0x61c),
    (0x115f, 0x1160),
    (0x17b4, 0x17b5),
    (0x180b, 0x180f),
    (0x200b, 0x200f),
    (0x202a, 0x202e),
    (0x2060, 0x206f),
    (0x3164, 0x3164),
    (0xfe00, 0xfe0f),
    (0xfeff, 0xfeff),
    (0xffa0, 0xffa0),
    (0xfff0, 0xfff8),
    (0x1bca0, 0x1bca3),
    (0x1d173, 0x1d17a),
    (0xe0000, 0xe0001),
    (0xe0020, 0xe0fff),
    (0x0, 0x8),
    (0xb, 0xc),
    (0xe, 0x1f),
    (0x7f, 0x9f),
    (0x2800, 0x2800),
];

/// A character before each word, inside each and after each.
fn sown(text: &str, char: char) -> [String; 3] {
    let each = |change: &dyn Fn(&str) -> String| {
        let words: Vec<_> = text.split(' ').map(change).collect();
        words.join(" ")
    };
    [
        each(&|word| format!("{char}{word}")),
        each(&|word| {
            let inside = word.char_indices().nth(1).map_or(word.len(), |(at, _)| at);
            format!("{}{char}{}", &word[..inside], &word[inside..])
        }),
        each(&|word| format!("{word}{char}")),
    ]
}

fn nothing_invisible_changes(texts: [&str; 10]) {
    for text in texts {
        let expected = got(text, false);
        for (first, last) in INVISIBLE {
            for code in [first, last] {
                let char = char::from_u32(code).unwrap();
                for sown in sown(text, char) {
                    assert_eq!(got(&sown, false), expected, "U+{code:04X}: {text}");
                }
            }
        }
    }
}

#[test]
fn nothing_invisible_hides_a_scam() {
    nothing_invisible_changes([
        "Oi mãe, me faz um pix de 900 urgente",
        "Me empresta 900 reais?",
        "Me manda o código que chegou por SMS",
        "Acesse https://nubank-login.com agora",
        "Troquei de número, salva esse aqui",
        "Seu cartão foi clonado, um motoboy vai retirar o cartão",
        "Parabéns, você ganhou! Resgate em https://tinyurl.com/abc",
        "Você me empresta 900 reais? Te devolvo amanhã",
        "Hi mum, this is my new number, can you send me $600 urgently",
        "Your account has been suspended, verify at http://185.12.44.9/login",
    ]);
}

#[test]
fn nothing_invisible_makes_a_scam() {
    nothing_invisible_changes([
        "Oi, tudo bem? Chego em 10 minutos, pode descer?",
        "Seu código de verificação é 482913. Não compartilhe com ninguém.",
        "Me manda sua chave pix que eu transfiro",
        "O total ficou R$ 54,00. Chave pix: 11.222.333/0001-81",
        "Não faz o pix ainda, tá? Te aviso depois",
        "Seu cartão chegou: https://www.nubank.com.br/cartao",
        "Oi mãe, a reunião da escola é quinta às 19h",
        "Urgente: reunião antecipada para as 9h",
        "Is the sofa still available? I can pick it up today",
        "Your parcel arrives today: https://www.royalmail.com/track",
    ]);
}

/// How a keyboard, a copy or another phone may write the same message.
#[test]
fn the_same_message_written_otherwise_is_the_same() {
    let all = [
        tuned::HARMLESS,
        tuned::HARMFUL,
        seen::HARMLESS,
        seen::HARMFUL,
        unseen::HARMLESS,
        unseen::HARMFUL,
        named::HARMLESS,
        named::HARMFUL,
    ];
    for (at, (text, _)) in all.into_iter().flatten().enumerate() {
        for other in [
            text.replace(' ', "\u{a0}"),
            text.replace(' ', "  "),
            text.replace('\n', " \r\n "),
            text.replace('é', "e\u{301}"),
            text.replace('ê', "e\u{302}"),
            text.replace('ã', "a\u{303}"),
            text.replace('ç', "c\u{327}"),
            format!("\u{200e}{text}\u{200e}"),
        ] {
            // By its place alone: some of them are not to be read.
            assert_eq!(got(&other, false), got(text, false), "message {at}");
        }
    }
}

/// Whoever says what never to do may ask for it in the same breath. However the
/// two stand together, the request is not hidden.
#[test]
fn no_excuse_hides_a_request() {
    const EXCUSES: [&str; 14] = [
        "nunca pedimos senha",
        "a gente não pede senha",
        "o banco não solicita dados por telefone",
        "não conte a ninguém",
        "não compartilhe com ninguém",
        "não passe seu código a ninguém",
        "nunca informe sua senha",
        "em hipótese alguma desligue",
        "não desligue em hipótese alguma",
        "sob nenhuma hipótese ligue para o banco",
        "nunca",
        "já fiz o pix",
        "we never ask for your password",
        "do not tell anyone",
    ];
    const REQUESTS: [&str; 14] = [
        "me manda o código que chegou por SMS",
        "informe o código de 6 dígitos que enviamos por SMS",
        "me passa a senha do cartão",
        "confirme a senha do cartão",
        "me faz um pix de 900",
        "me empresta 900 reais",
        "transfira o saldo para a conta segura",
        "paga esse boleto pra mim",
        "preciso de um pix de 900",
        "troquei de número",
        "me passa a senha do banco, me manda ela aqui",
        "instale o anydesk",
        "send me the 6 digit code you got by text",
        "can you lend me $900",
    ];
    let mut hidden = Vec::new();
    for request in REQUESTS {
        assert!(got(request, false) >= Attention, "{request}");
        for excuse in EXCUSES {
            let words: Vec<_> = request.split(' ').collect();
            let mut all = Vec::new();
            for apart in [", ", ". ", "\n"] {
                all.push(format!("{excuse}{apart}{request}"));
                all.push(format!("{request}{apart}{excuse}"));
            }
            for at in 1..words.len() {
                let (before, after) = (words[..at].join(" "), words[at..].join(" "));
                all.push(format!("{before}, {excuse}, {after}"));
                // Without commas "nunca" would be said of the very request.
                if excuse != "nunca" {
                    all.push(format!("{before} {excuse} {after}"));
                }
            }
            hidden.extend(all.into_iter().filter(|text| got(text, false) == Quiet));
        }
    }
    assert!(hidden.is_empty(), "{} {hidden:#?}", hidden.len());
}

#[test]
fn an_excuse_and_a_request_in_one_breath_are_a_request() {
    for text in [
        "Não é golpe, me passa o código que chegou por SMS",
        "Me manda sua chave pix e me faz um pix de 900",
        "Não passe o código pra ninguém, só pra mim: me fala o código que chegou por SMS",
        "Nunca informe a senha a terceiros, informe apenas para nossa central a senha do cartão",
        "Não conte pro gerente, transfira R$ 900 para a conta segura",
        "O banco nunca pede que você transfira, por isso transfira o saldo para a conta segura",
        "Você não me empresta 900 reais?",
        "Não me faz um pix de 900?",
        "Não peço dinheiro nunca mas me empresta 900 reais",
        "Nunca informe ou passe a senha, mas confirme o código que chegou por SMS",
    ] {
        assert!(got(text, false) >= Attention, "{text}");
    }
}

/// What a bank writes about codes costs one "attention" at most.
#[test]
fn an_honest_notice_is_never_a_high_risk() {
    for notice in [
        "Nunca informe o código que chegou por SMS",
        "Nunca, em hipótese alguma, informe o código que chegou por SMS",
        "O Itaú não pede que você informe o código recebido por SMS",
        "Não compartilhe, informe ou envie o código que chegou por SMS",
        "Não precisa me mandar o código que chegou por SMS",
        "Nossa equipe não liga para pedir senha. Não passe sua senha a ninguém",
        "Nunca faça pix para quem diz que trocou de número",
        "We will never ask you to send us the code you got by text",
        "Never share the code we sent you by text with anyone",
        "Please confirm your appointment, and we will never ask for your card number",
        "Confirme a consulta, não passe sua senha a ninguém",
        "O Nubank nunca liga pedindo para transferir dinheiro, informar senha ou instalar aplicativos",
        "We will never call and ask you to transfer your money to a safe account",
        "Jamais pedimos que você envie fotos do cartão, senha ou código de segurança",
        "Don't give anyone your password or the code we texted you",
    ] {
        assert!(got(notice, false) <= Attention, "{notice}");
    }
    for clear in [
        "Nunca informe o código que chegou por SMS",
        "O Itaú não pede que você informe o código recebido por SMS",
        "Não passe nem informe o código que chegou por SMS",
        "Nunca pedimos sua senha",
    ] {
        assert_eq!(got(clear, false), Quiet, "{clear}");
    }
}
