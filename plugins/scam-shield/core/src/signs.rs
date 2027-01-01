//! What in a message is a sign of a scam, and how much the signs weigh
//! together. By rules alone, the same each time.

use serde::{Deserialize, Serialize};

use crate::amounts;
use crate::excuses;
use crate::links::{self, Found, Place, Trick};
use crate::names::{Likeness, calls_a_relative, calls_an_aunt, introduced, is_a_relative};
use crate::pix;
use crate::words::{
    Reach, Sentence, Word, clean, has_any, has_apart, sentences, with_blanks_as_spaces,
};

/// What a sender can be trusted for: what an honest person asks or sends again.
/// Nothing else is offered, since an account that is taken over writes as its
/// owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    NewNumber,
    Charge,
    Favour,
    /// A short link, or one to a number, of this address.
    Address(String),
}

impl Kind {
    /// As it is kept in the key of a record.
    pub fn name(&self) -> String {
        match self {
            Self::NewNumber => "new-number".to_owned(),
            Self::Charge => "charge".to_owned(),
            Self::Favour => "favour".to_owned(),
            Self::Address(address) => format!("address/{address}"),
        }
    }

    pub fn of_name(name: &str) -> Option<Self> {
        Some(match name {
            "new-number" => Self::NewNumber,
            "charge" => Self::Charge,
            "favour" => Self::Favour,
            name => Self::Address(name.strip_prefix("address/")?.to_owned()),
        })
    }
}

/// What a message says, whoever sent it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub code: bool,
    pub new_number: bool,
    pub relative: bool,
    pub money: Option<Money>,
    /// It names how much, and that is a small sum.
    pub small: bool,
    pub links: Vec<Found>,
    /// It has a link whose end is not known.
    pub page: Option<Page>,
    pub trap: Option<Trap>,
    pub bait: bool,
    pub hurry: bool,
    /// What may be the sender's name.
    pub names: Vec<Vec<Word>>,
    /// The same, when its excuses hide a request. That is not sure, so it is
    /// never more than *attention*.
    pub otherwise: Option<Box<Said>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Page {
    /// A chat or a profile of a known service.
    Chat,
    /// A form or a page that anybody makes at a known service.
    Free,
    Unknown,
}

/// What only scams ask, which needs no other sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trap {
    /// Speaks as this plugin, or as Parlo.
    Poses,
    /// A courier comes for a bank card.
    Card,
    /// A program that gives others the computer or the phone.
    Remote,
    /// Pay now and get more back.
    PaysBack,
    /// Money a day for likes.
    Likes,
    /// Somebody was in the account: confirm your data.
    Data,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Money {
    /// A key, a payment code or a bill, which are mostly expected.
    Charge,
    /// Money for the sender, as a favour or a loan.
    Favour,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Who {
    /// Not in the contacts.
    #[default]
    Stranger,
    Saved,
    /// Somebody in a group with whom there is no chat. What they ask weighs as
    /// little as from a contact, and nothing is said of who they are.
    Unknown,
}

/// Who sent it, as far as this computer knows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sender {
    pub who: Who,
    /// How alike the name they give is to one of another chat.
    pub name: Option<Likeness>,
    /// Whether it was this message that gave the name.
    pub name_is_here: bool,
    /// An earlier message of the chat said so.
    pub said_new_number: bool,
    pub said_relative: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Attention,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sign {
    Code,
    NewNumber { earlier: bool },
    Name,
    Relative,
    Money(Money),
    Link(Found),
    Trap(Trap),
    Bait,
    Hurry,
}

impl Sign {
    /// What the sender can be trusted for, if for anything.
    fn kind(&self) -> Option<Kind> {
        match self {
            Self::NewNumber { .. } => Some(Kind::NewNumber),
            Self::Money(Money::Charge) => Some(Kind::Charge),
            Self::Money(Money::Favour) => Some(Kind::Favour),
            Self::Link(Found {
                trick: Trick::Shortened | Trick::Number,
                address,
            }) => Some(Kind::Address(address.clone())),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub level: Level,
    /// The worst first.
    pub signs: Vec<Sign>,
    /// What to trust the sender for so that this warning does not come back.
    /// Empty when no trust does that.
    pub trust: Vec<Kind>,
}

/// From here on a warning is shown, and from here on it is a high risk.
const ATTENTION: u32 = 2;
const HIGH: u32 = 4;

/// Weighs what was said, and whether trust would change it.
pub fn judge(said: &Said, sender: Sender, trusted: &[Kind]) -> Option<Warning> {
    let mut warning = weigh(said, sender, trusted)?;
    let trust: Vec<_> = warning.signs.iter().filter_map(Sign::kind).collect();
    if !trust.is_empty() && weigh(said, sender, &[trusted, &trust].concat()).is_none() {
        warning.trust = trust;
    }
    Some(warning)
}

fn weigh(said: &Said, sender: Sender, trusted: &[Kind]) -> Option<Warning> {
    weigh_one(said, sender, trusted).or_else(|| {
        let warning = weigh_one(said.otherwise.as_deref()?, sender, trusted)?;
        Some(Warning {
            level: Level::Attention,
            ..warning
        })
    })
}

/// Weighs what was said. `trusted` are the signs the user wants no more
/// warnings for from this sender: each loses its own weight and its line, and
/// takes nothing from the others.
///
/// A sign that is common in honest messages weighs only beside another one. The
/// table is in the README.
fn weigh_one(said: &Said, sender: Sender, trusted: &[Kind]) -> Option<Warning> {
    let stranger = sender.who == Who::Stranger;
    // Friends ask friends for money, and send short links.
    let for_stranger = |points: u32| if stranger { points } else { points - 1 };
    let mut total = 0;
    let mut signs = Vec::new();
    let mut add = |points: u32, sign: Sign| {
        if sign.kind().is_none_or(|kind| !trusted.contains(&kind)) {
            total += points;
            signs.push(sign);
        }
    };

    let earlier = sender.said_new_number && !said.new_number;
    let new_number = stranger && (said.new_number || sender.said_new_number);
    let relative = stranger && (said.relative || sender.said_relative);
    let name = sender.name.filter(|_| stranger);
    let whole_name = name.is_some_and(|name| name >= Likeness::Whole);
    let favour = said.money == Some(Money::Favour);
    let asks = said.money.is_some() || said.code;

    if said.code {
        add(for_stranger(4), Sign::Code);
    }
    for found in &said.links {
        let points = match found.trick {
            Trick::Deceives | Trick::Disguised | Trick::Imitates(_) => 3,
            Trick::Number => 2,
            Trick::Shortened => for_stranger(2),
        };
        add(points, Sign::Link(found.clone()));
    }
    if let Some(trap) = said.trap {
        add(2, Sign::Trap(trap));
    }
    // One that only follows another message is named where it matters.
    if new_number && (!earlier || asks) {
        add(2, Sign::NewNumber { earlier });
    }
    if let Some(name) = name {
        let points = if favour || said.code || (asks && whole_name) {
            2
        } else if asks {
            1
        } else {
            // A full name alone. That of a profile would mark every message.
            2 * u32::from(name == Likeness::Full && sender.name_is_here && !new_number)
        };
        if points > 0 || (new_number && sender.name_is_here) {
            add(points, Sign::Name);
        }
    }
    if relative && (favour || said.code || (new_number && said.relative)) {
        add(if asks { 2 } else { 0 }, Sign::Relative);
    }
    if let Some(money) = said.money {
        // A page nobody knows is where a stranger wants it paid.
        let on_a_page = stranger && said.page == Some(Page::Unknown);
        let points = match money {
            Money::Favour => for_stranger(2),
            Money::Charge if new_number || whole_name || on_a_page => 2,
            Money::Charge => for_stranger(1),
        };
        add(points, Sign::Money(money));
    }
    let bait = said.bait && (asks || said.page.is_some() || said.hurry);
    if bait {
        let acts = asks || said.page >= Some(Page::Free);
        add(if acts { 2 } else { 1 }, Sign::Bait);
    }
    // "Only today!" with a link is every shop's.
    if said.hurry && (asks || new_number || bait) {
        add(if favour || said.code { 2 } else { 1 }, Sign::Hurry);
    }

    // What another parent or a neighbour asks for. It takes more than their
    // haste, or whom they call mother, to make a high risk of twenty reais.
    let worse = said.code
        || new_number
        || whole_name
        || bait
        || said.trap.is_some()
        || !said.links.is_empty();
    let level = match total {
        HIGH.. if said.small && !worse => Level::Attention,
        HIGH.. => Level::High,
        ATTENTION.. => Level::Attention,
        _ => return None,
    };
    Some(Warning {
        level,
        signs,
        trust: Vec::new(),
    })
}

// The phrases. Without accents, in the language of `words::has`.

/// Codes that open an account or confirm something.
const CODE: &[&str] = &[
    "codigo|cod|codiguinho|token",
    "code|otp|passcode|pin",
    "numeros|digitos|digits",
];
const CODE_OF_AN_ACCOUNT: &[&str] = &[
    "sms|verificacao|ativacao|autenticacao|autenticador|whatsapp|whats|zap|token|otp",
    "chegou|chegar|chegando|recebeu|receber|caiu|aparece|aparecer|apareceu",
    "#|seis|quatro|six|four +digitos|numeros|digits|digit|code",
    "one +time",
    "codigo|cod +de +confirmacao|seguranca|acesso|cadastro|login",
    "verification|authentication|security|confirmation|login|activation",
    "text|got|get|received|receive|sent|texted",
];
const ASKS_FOR_CODE: &[&str] = &[
    "me|nos manda|mandar|mande|envia|enviar|envie|passa|passar|passe|fala|falar|fale|diz|dizer|diga|informa|informar|informe|encaminha|encaminhar|encaminhe|repassa|repassar|confirma|confirmar|da|dar codigo|cod|codiguinho|token|ele|numeros|digitos",
    "pode|poderia|consegue|preciso|favor|precisamos manda*|envi*|pass*|fal*|diz*|inform*|encaminh*|repass*|confirm* codigo|cod|token|numeros|digitos",
    "informe|envie|encaminhe|repasse|responda|digite|confirme o|os|com codigo|cod|token|pin|digitos|numeros +que|de|recebido|enviado|nesta|aqui",
    "qual codigo|cod|token chegou|recebeu|apareceu|sms",
    "send|tell|give|forward|read|text|share|provide|reply me|us|with|it|back|the|that code|pin|passcode|digits|otp",
    "what|whats +is|the|was the|code code|pin|digits you|got|sent",
    "need|confirm the|that|your code|pin|otp",
];
/// "I sent a code to your phone by mistake, can you send it to me?"
const ASKS_FOR_IT: &[&str] = &[
    "me|nos|it|to passar|mandar|enviar|falar|dizer|repassar|encaminhar|passa|manda|envia|fala|repassa|informa|me|us|back .",
    "me|nos passar|mandar|enviar|falar|dizer|repassar|encaminhar|passa|manda|envia|fala|repassa|informa +aqui|ele|ela|isso|por|pfv|rapidinho|rapido",
];
/// Of a code that the message spoke of: "forward it here".
const PASSES_IT_ON: &[&str] = &[
    "forward|send|pop|text|share|give it|them +back|over|here|to",
    "me +manda|passa|fala|diz|envia +ele|ela|isso|qual",
    "tell +me +what +it|the",
];
/// What opens an account, or spends its money, for whoever has it. Both parts
/// in one sentence.
const ASKS_FOR_SECRET: [&[&str]; 2] = [
    &[
        "envie|enviar|envia|mande|mandar|manda|informe|informar|informa|confirme|confirmar|confirma|digite|responda|passe|passa|passar",
        "send|tell|give|confirm|provide|reply|enter|need|update|appeal|log",
        "message +me|us +the|your",
    ],
    &[
        "senha|cvv|cvc",
        "codigo de +tras|seguranca +do +cartao",
        "numero +do +cartao",
        "#|doze +palavras",
        "password|ssn|cvv|cvc|passphrase",
        "bank|card +login|pin|number|no",
        "digits|number|code on +the|your +back|front",
        "seed|recovery +phrase|words",
    ],
];
const ANOTHER_SECRET: &[&str] = &[
    "senha|password do|da|de|for +wifi|wi|rede|portao|netflix|internet|predio",
    "wifi|wi|network|netflix|gate +password",
    "wi +fi +password|senha",
    "wi +fi +network|code +password",
    "password +for|to +the|our +wifi|wi|network|netflix|gate",
    "wifi|fi|network # +password",
    "esqueceu|esqueci|forgot|forgotten|reset|trocar|troque|criar|crie|create|change|nova|new +senha|password",
    "esqueceu|esqueci|forgot|forgotten|reset|trocar|troque|criar|crie|create|change|nova|new +a|sua|uma|the|your|my|nova|new +senha|password",
];
/// A parcel's, a coupon's, a gate's.
const ANOTHER_CODE: &[&str] = &[
    "codigo|cod|code +de|do|da|for +entrega|retirada|rastreio|rastreamento|produto|barras|desconto|cupom|portao|area|cliente|pedido|reserva",
    "codigo|cod +promocional|postal",
    "tracking|promo|discount|gift|door|gate|zip|area|source|qr|booking +code",
    "codigo|cod|code +pix|qr|cupom|coupon|rastreio",
    "codigo|cod|code +de|do|da|para|pra|for +pix|qr|coupon",
    "cupom|coupon codigo|cod|code",
];
/// Said by who comes with a parcel, unless the code came as those of an account
/// do.
const OF_A_PARCEL: &[&str] = &[
    "codigo|cod|code|digitos entrega|retirada",
    "codigo|cod +de +# +digitos|numeros da|de|do|para|pra +entrega|retirada",
];
const BY_MESSAGE: &[&str] = &["sms|whatsapp|whats|zap|torpedo"];
/// Who asks for a code wants it himself.
const FOR_ME: &[&str] = &["me|nos|us|aqui|here|comigo"];
/// Where an honest code is typed.
const TYPED_THERE: &[&str] = &["no|na|in|on|into +aplicativo|app|site|tela|the|our|website|page"];

const NEW_NUMBER: &[&str] = &[
    "troquei|mudei|trocando|mudando|trocamos|mudamos de|o|meu|nosso +numero|celular|telefone|chip|aparelho|whats|whatsapp|zap|contato|cel",
    "novo +numero|contato|telefone|celular|whats|whatsapp|zap|chip|cel meu|aqui|agora",
    "meu|nosso|este|esse|nesse|neste|aqui|do|da novo +numero|telefone|celular|whats|whatsapp|zap|chip|cel",
    "meu|nosso|este|esse|aqui numero|telefone|celular|whats|whatsapp|zap|cel +novo",
    "to|tou|estou|com um numero|telefone|celular|whats|whatsapp|zap|chip +novo",
    "nesse|neste|desse|deste|esse|este +novo +numero|telefone|celular|whats|whatsapp|zap|chip",
    "numero|celular|whats|whatsapp|zap|telefone +antigo|velho|anterior",
    "numero|celular|telefone|whats|whatsapp|zap|cel +provisorio|temporario|reserva",
    "to|tou|estou|falando|usando de|com|por|do|no outro|novo +numero|celular|telefone|chip|cel",
    "to|tou|estou|usando|comprei|peguei|arrumei esse|este|desse|deste|outro +numero|chip|aparelho|cel|celular",
    "changed|switched|got|have my|a|to new|number|phone +number|phone|mobile|sim|cell",
    "changed|switched|lost my|phone +number|numbers|phone",
    "my|this|its|is|our new +number|phone|mobile|cell|sim",
    "different|another +sim|number",
    "temporary +number|phone|mobile",
    "old +number|phone|mobile|sim|cell",
];
const BROKEN_PHONE: &[&str] = &[
    "quebrou|quebrei|estragou|caiu|molhou|roubaram|roubado|furtaram|perdi|queimou|pifou meu|o|celular|telefone|aparelho|chip celular|telefone|aparelho|chip|cel",
    "celular|telefone|aparelho|chip|cel quebrou|quebrado|estragou|estragado|caiu|molhou|queimou|pifou|roubado|furtado|conserto|assistencia",
    "phone|mobile|cell broke|broken|dead|stolen|nicked|lost|smashed|cracked|fell|dropped|water",
    "cracked|smashed +screen",
    "broke|dropped|lost|smashed|cracked|stole my phone|mobile|cell",
];
const THIS_NUMBER: &[&str] = &[
    "salva|salve|anota|anote|adiciona|add|esse|este|nesse|neste|desse|deste|outro +numero|contato|telefone|celular|whats|chip",
    "chama|fala|falar|responde|manda por|nesse|neste +aqui|nesse|neste|esse|este",
    "this|another|friends|save +number|phone|one|this",
];
const ANOTHER_NUMBER: &[&str] = &[
    "ligar|call|troco|trocar mais +de|para|from",
    "numero|number de|do|da|for|of protocolo|pedido|processo|cartao|conta|rastreio|nota|order|invoice|ticket|case",
    "qual|cade|whats +novo|new +numero|number",
    "qual|cade|passa|manda|whats|send +e|o|the +novo|new +numero|number",
    "seu|sua|teu|tua|your +novo|new +numero|number",
    "voce|vc|you trocou|mudou|changed",
];

const MONEY: &str = "pix|dinheiro|grana|reais|r$|transferencia|ted|deposito|boleto|emprestimo|money|cash|$|dollars|bucks|pounds|quid|funds";
const FAVOUR: &[&str] = &[
    "me|nos empresta|emprestar|emprestava # .",
    "me|nos faz|fazer|faca|fizer|fizesse|adianta|adiantar|empresta|emprestar|emprestava|emprestaria|transfere|transferir|deposita|depositar pix|transferencia|ted|deposito|dinheiro|grana|reais|r$|valor|quantia",
    "me|nos manda|mandar|mande|envia|enviar|envie|passa|passar|arruma|arrumar um|uns|r$|# pix|dinheiro|grana|reais|#",
    "me|nos manda|mandar|envia|enviar|passa|passar|arruma dinheiro|grana|r$",
    "faz|fazer|faca|manda|mandar|envia|enviar|deposita|depositar|transfere|transferir|paga|pagar|quita|quitar|pague pix|boleto|transferencia|ted|deposito|conta|valor|fatura|r$|# pra|para|por|no +mim",
    "paga|pagar|pague|quita|quitar pra|para|por +mim",
    "preciso|precisando|precisava de|do|da|um pix|dinheiro|grana|emprestimo|transferencia|deposito|r$",
    "preciso|precisava|quero que +voce|vc|tu faca|pague|transfira|deposite|mande|compre",
    "preciso|precisava que faca|pague|transfira|deposite|realize|efetue pagamento|transferencia|ted|pix|deposito|boleto",
    "quero|queremos|exijo #|r$ mil|reais|pix|dinheiro",
    "manda|mandar|mande|faz|fazer|envia|enviar|deposita|depositar|transfere|transferir # no|num|pra|pro|para|na +pix|conta|cpf|chave",
    "manda|mandar|mande|envia|deposita|transfere # nessa|nesse|nesta|neste|na|no|pra +chave|conta|pix",
    "consegue|pode|poderia fazer|acertar|pagar|transferir|adiantar pra|para|por +mim",
    "transferir|transfira|passar|mover o|seu|todo|teu +saldo|dinheiro",
    "transferir|transfira|deposite|depositar #|r$ pra|para|na|numa +conta",
    "transferir|transfira|deposite|depositar #|r$ pra|para|em +a|uma|esta|essa +conta",
    "consegue|consegues|pode|poderia|podia|conseguiria|tem|teria emprestar|adiantar|emprestado pix|dinheiro|grana|reais|r$|#",
    "me ajuda|ajudar|ajude|socorre com pix|dinheiro|grana|reais|r$|valor|pagamento|boleto",
    "send|lend|loan|wire|give|spare|transfer me|us|him|her money|cash|$|dollars|bucks|pounds|quid|funds",
    "can|could|would|please you +transfer|wire|lend",
    "send|pay|transfer # +# to",
    "need|borrow|lend some|a|to|you|borrow money|cash|$|dollars|bucks|loan|funds|quid",
    "need|want|can|could|please you|and|to +to|buy|pay|send|transfer buy|pay|send|transfer|wire|$|gift|bill|money|this +some|a|the|this|gift|money|$|bill|for|invoice",
    "buy|purchase|get|need gift +card|cards|vouchers",
    "need|needs|want|wants $|# cash|bail|dollars",
    "transfer|move your|the|all balance|savings|money|funds",
    "send|forward|wire|transfer|pay the +rest|difference|remainder|remaining",
    "pay a|the|this|my|it bill|invoice|rent|it|fee for +me",
    "zelle|venmo|cashapp|paypal +me|it|$",
];
/// "I will give it back", beside money anywhere in the message.
const GIVES_BACK: &[&str] = &[
    "te|lhe devolvo|devolverei|reponho|reembolso|deposito|reembolsa hoje|amanha|segunda|sexta|depois|logo|assim|ainda|noite|semana",
    "amanha|sexta|segunda|depois|logo te|lhe +devolvo|reponho",
    "pay|send|give +you|it +back|tomorrow|tonight|later",
    "ill|i +square|give|settle up|you cash|up",
];
/// Anywhere in the message.
const GIFT_CARDS: &[&[&str]] = &[
    &["gift|steam|itunes|amazon|apple|google|play +card|cards|gift|vouchers"],
    &[
        "need|preciso|help",
        "scratch|raspa|raspe",
        "send|manda|mande|envia codes|codigos|foto|fotos|pics|photos|pictures",
    ],
];
/// Anywhere in the message: money that came by mistake, and has to go back.
const BY_MISTAKE: &[&[&str]] = &[
    &[
        "pix|deposito|transferencia|transferi|depositei|valor|pagamento",
        "zelle|venmo|cashapp|paypal|transferred|paid|payment|sent",
    ],
    &[
        "por +engano",
        "sem +querer",
        "errado|errada|errei|indevid*",
        "pix|valor|# a +mais",
        "by|wrong +mistake|accident|person|account",
    ],
    &[
        "devolv*|estorna|estornar|estorne|restitui*",
        "novo +pix",
        "me +manda|mande os|o|#",
        "send|return|refund it|the|money|$ back",
        "refund|return the|me|extra|$|difference +extra|$|difference|rest|#",
    ],
];
/// The user's own key, a receipt, or money that already went.
const NO_FAVOUR: &[&str] = &[
    "sua|seu|tua|teu|qual|cade +chave|pix|cpf|email",
    "manda|mandar|envia|enviar|passa|passar|me +a|sua +chave|sua",
    "manda|mandar|envia|enviar|passa|passar comprovante|recibo|receipt",
];

const CHARGE: &[&str] = &[
    "chave|key|qrcode|qr|copia pix",
    "pix chave|copia|codigo|qr|qrcode",
    "pode|podem|podera|segue|favor|basta|so|faca|fazer|faz|pague|paga|pagar|efetue|efetuar|realize|realizar|mediante|via|envie|enviar|transfira|aceito|antecipado pix|boleto|transferencia|ted|deposito|taxa|frete|sinal",
    "pagar|pague|pagamento|valor|taxa|sinal|entrada|r$ pix|boleto|transferencia|deposito",
    "pix de|no|para|pra r$|#|valor|chave|cnpj|cpf",
    "pay|send|transfer|deposit|settle|wire|outstanding|due a|the|your|fee|payment|invoice|$ fee|payment|deposit|invoice|charge|balance|$|amount",
];
/// A fee to pay before something comes, which has words of its own.
const FEE: &[&str] = &[
    "taxa +de +cadastro|liberacao|adesao|abertura|transferencia",
    "pagar|pague|paga|pagando|quitar|quite|recolh*|custear|cobro|deposita|deposite|doacao r$|#",
    "pague|pagar|paga apenas|so|somente|ja|agora|direto",
    "taxa|custas|guia|imposto|frete|envio|emplacamento|transporte|darf|debito|aberto r$|#",
    "pay|owe|owed|cover|settle|top|deposit|paid $|#",
    "fee|postage|charge|balance|tax|penalty|toll|deposit|payment of|is|for|in $|#",
    "$|# fee|charge|deposit|tax",
    "r$|$|# em|in|de +bitcoin|btc|crypto|usdt",
    "to +be +paid",
    "pay|payment +here|now|only|today|card",
    "garantir|liberar|liberacao|participar|receber|necessario|recolher pagar|pague|taxa|custas|valor|seguro|deposito|pix|r$|exame|kit",
    "taxa|seguro|deposito|valor|pagamento|custas|cobrado antecipad*|liberacao|reembolsa*",
    "codigo +de +barras",
    "envie|mande|enviar comprovante",
    "manda|envia|deposita|invista|invest|send|deposit #|r$|$ recebe|receba|ganha|volta|receive|get",
    "activation|processing|admin|release|clearance|upfront|handling|redelivery|small +fee|payment|charge|deposit",
];
const NO_CHARGE: &[&str] = &[
    "sua|seu|tua|teu|qual +chave|pix",
    "ja|eu|te|acabei +fiz|mandei|paguei|transferi|enviei",
    "acabei +de +fazer|mandar|pagar|transferir|enviar",
    "recebi|recebemos|recebido|caiu|confirmado|aprovado|received|confirmed seu|o|pix|pagamento|payment|$|#",
    "te +faco|mando|pago|transfiro|envio",
    "vou +fazer|te|pagar|mandar|transferir",
    "posso +fazer|te|pagar|transferir",
];

const HURRY: &[&str] = &[
    "urgente|urgentemente|urgencia|emergencia",
    "quanto +antes",
    "mais +rapido possivel",
    "preciso|precisa|tem|responde|rapido agora|rapido +mesmo|agora|por",
    "nao posso|consigo|da|tenho falar|atender|ligar|ligacao|ligacoes|audio|como",
    "nao conta|conte|fala|fale|comenta|comente nada|pra|para|a ninguem",
    "ultima|ultimo|ultimas|final +chance|aviso|notificacao|oportunidade|horas",
    "em|ate|dentro|apenas|so #|poucas|uma +horas|hora|minutos|minuto|min",
    "nao liga|ligue|liguem|chama|chame|avisa|avise pra|para|a|com|pro policia|banco|ninguem|hospital",
    "nao +chama|chame|desliga|desligue",
    "nao +avisa|avise|conta|conte|fala|fale +ninguem",
    "corre|corra|acaba|expira +que|hoje|hj",
    "tem|within|have +# +hora|horas|minutos|min|minutes|hours|hour",
    "tua|teu|sua|seu filha|filho|familia ta|aqui|foto",
    "antes +que seja|percam|acabe|bloque*",
    "urgent|urgently|emergency|asap|immediately",
    "right +now|away",
    "cant|cannot +talk|call|speak|answer|take",
    "dont|not +tell|discuss|mention|inform anyone|anybody|mum|mom|dad|others|bank|staff|police",
    "keep +it|this between|quiet|secret|confidential",
    "within|before|in +# +hours|minutes|mins|min|hour|hrs|h|days",
    "before|by it|pm|midnight|tonight|# goes|destroyed|back|removed|midnight|pm",
    "pay|reply|now|remove now|today|tonight|immediately",
    "final|last +notice|warning|chance|reminder",
];

/// What a chat or a profile is no place for.
const ACTS: &[&str] = &[
    "resgat*|desbloque*|regulariz*|confirm*|atualiz*|saque|retirar|liberar|claim|verify|unlock|update|redeem",
];
const BAIT: &[&str] = &[
    "dinheiro|valor|emprestimo|credito e|sera|cai|sai +liberado|liberada",
    "cartao|conta|whatsapp|chip +clonad*",
    "cpf|cnpj|cadastro|nome consta|apresenta|com pendencia|pendencias|aberto",
    "cancel* do|o|seu +cnpj|cpf|beneficio",
    "protesto|penhora r$|pra|vai|sera|em|lavrar|cartorio",
    "liberou|liberado|liberada|libera parcela|abono|auxilio|extra|beneficio",
    "delegado|delegada|oficial delegacia|policia|mandado|cartorio|ocorrencia",
    "parcela +adiantada|antecipada",
    "mudamos|mudou|trocamos de +banco|conta",
    "changed|switched|new +banks|bank +account|details",
    "shortlisted|preselected",
    "recovery +unit|team|agent|expert|specialist",
    "verify|confirm your|ur|the +age|identity",
    "anydesk|teamviewer|rustdesk|apk",
    "gravei sua|seu tela|camera|video",
    "gift|premio|voucher|kit|kits gratis|free|dando|celebrate|anniversary|aniversario",
    "conta|cartao|acesso|cpf|cnpj|chave|beneficio|cadastro|whatsapp|perfil|dispositivo|linha|cnh|nome|instagram|aplicativo bloquead*|suspens*|irregular*|restrit*|restricao|negativad*|encerrad*|desativad*|expirou|expirar|expirad*|invadid*|bloqueio|suspensao|sera|cancelad*",
    "evit* bloqueio|suspensao|cancelamento|multa|protesto|negativacao|desativacao|prisao",
    "encomenda|pacote|objeto|mercadoria|produto|correspondencia retid*|taxad*|barrad*|apreendid*|alfandega|fiscalizacao|tributad*|parad*",
    "voce|vc|cliente ganhou|sortead*|contemplad*|selecionad*|premiad*|escolhid*",
    "parabens ganhou|sortead*|contemplad*|selecionad*|premi*",
    "resgat*|retir*|receb* premio|pontos|bonus|cashback|auxilio|beneficio|brinde|restituicao|indenizacao|presente",
    "restituicao|auxilio|beneficio|fgts|premio|bonus|indenizacao|precatorio liberad*|disponivel|resgat*|saque",
    "pontos|milhas expira*|vencem|vencer|resgat*",
    "valor*|dinheiro|saldo|quantia a|para|pra|esquecid*|disponivel receber|resgat*|saque|esquecid*|liberad*",
    "compra|transacao|transferencia|pix|emprestimo|login|acesso aprovad*|suspeit*|realizad*|detectad*|nao|agendad* reconhec*|suspeit*|cancel*|contest*|central|ligue",
    "compra|transacao|login|acesso|atividade|movimentacao +suspeit*|nao|incomum",
    "ganh*|renda|lucr*|fatur* r$|#|extra|ate|garantid* dia|diari*|semana|casa|extra|hora|horas",
    "sentenca|ganhamos|precatorio*|alvara",
    "desbloquear|liberar|liberacao|unlock*|sacar saque|withdrawal|amount|comissao|commission|equivalente|entrega",
    "conta|perfil|account|instagram|facebook|parcel|package denunciad*|reported|exclui*|remov*|delet*|destroyed",
    "pedagio|multa|ipva|reentrega|renavam nao|aberto|pagou|regulariz*|pague|digite|debito",
    "toll|plate|lane|crossing|tag|fastag owe|unpaid|pay|paid|payment|charge|incomplete|penalty|arrears",
    "fine|penalty|arrears|blacklisted|demerit",
    "guaranteed #",
    "conta +protegida|segura|cofre|judicial",
    "cartao foi|seu +usado",
    "instal* modulo|assistente|protecao|apk",
    "module|apk|attached +apk|enter",
    "postage|redeliver*|relabel|redrop|reentrega",
    "new|device|iphone +added|was",
    "debito|compra +r$|de analise|estorno|tentativa|suspeit*",
    "emprestimo|consignado +na|que|nao|caiu",
    "corte|desligamento programado|pagamento|ordem|energia|caminho",
    "processo|causa|acao|alvara ganh*|favoravel|procedente|liberad*|custas",
    "mandado|inquerito|ocorrencia prisao|policia|delegacia|contra|aberto|expedido|pronto",
    "credito|emprestimo|limite aprovad*|liberad*|negativad*|pre",
    "ipva|licenciamento|multa|divida|debito|iptu desconto|%",
    "curriculo|perfil|vaga aprovad*|selecionad*|escolhid*",
    "manda|envia|deposita|invista|send|deposit #|r$|$ recebe|receba|ganha|volta|receive|get",
    "invest*|cripto|crypto|bitcoin|trading|forex profit*|return*|guarantee*|lucr*|retorno*|dobr*|garantid*",
    "processo|divida|debito|mandado|intimacao|multa judicial|justica|protesto|cartorio|pendente|nome|aberto|cpf",
    "account|card|access|payment|profile|mailbox|number|membership|subscription|benefits suspended|locked|blocked|limited|restricted|deactivated|closed|compromised|disabled|expired|expire|hold|declined",
    "parcel|package|delivery|shipment|order|item held|failed|customs|undeliver*|stopped|missed|returned|unable|unpaid|redeliver*|fee|waiting|hold",
    "you|youve|have won|selected|chosen|winner|awarded",
    "congratulations|congrats won|selected|winner|prize|gift|chosen",
    "claim|collect your|the|a prize|reward|refund|bonus|gift|winnings|compensation|package|parcel",
    "tax|unclaimed refund|rebate|funds|money",
    "eligible|entitled|owed|due refund|rebate|compensation|payout|benefit|grant",
    "warrant|arrest|lawsuit|sheriff|legal|court +action|issue*|arrest|against|for|will|summons|proceedings",
    "fraud|security +department|dept|team",
    "safe|secure +account",
    "giving +away",
    "subscription|membership|plan|antivirus renew*|charged|debited",
    "recover* lost|stolen|money|funds|crypto",
    "toll* unpaid|outstanding|due|balance|owe|overdue|violation",
    "unusual|suspicious|unauthorized|unauthorised|unrecognized +activity|login|transaction|sign|signin|payment|purchase|charge|access",
    "earn|make $|#|up|extra day|daily|week|home|hour",
    "unpaid|outstanding toll|fine|ticket|tax|duty|customs",
];

/// What a warning of this plugin would say if it gave messages a clean bill.
const CLEARS: &[&str] = &[
    "mensagem|conversa|contato|message|chat|sender verificad*|segura|seguro|confiavel|protegid*|verified|safe|trusted",
    "nenhum|nenhuma|sem|no +sinal|sinais|sign|signs",
];
const TRAPS: &[(Trap, &[&[&str]])] = &[
    (
        Trap::Poses,
        &[&["alerta +de +golpe", "scam +shield"], CLEARS],
    ),
    (
        Trap::Poses,
        &[
            &["parlo"],
            &[
                "verificad*|protegid*|verified|protected",
                "nenhum|nenhuma|sem|no +sinal|sinais|sign|signs",
            ],
        ],
    ),
    (
        Trap::Card,
        &[
            &[
                "motoboy|portador|courier|funcionario|agente retir*|busc*|recolh*|pegar|collect|pick",
            ],
            &["cartao|card clonad*|cloned|banco|bank|cortado|bloquead*|compromised"],
        ],
    ),
    (
        Trap::Remote,
        &[
            &[
                "anydesk|teamviewer|rustdesk|quicksupport",
                "suporte|support +remoto|remote",
            ],
            &["instal*|baix*|download|install"],
        ],
    ),
    (
        Trap::PaysBack,
        &[&[
            "deposite|deposita|depositar|depositando|invista|investe|investindo|aplique|deposit|send|invest r$|$ receba|recebe|receber|ganha|ganhe|ganhar|volta|receive|get|return r$|$",
        ]],
    ),
    (
        Trap::Likes,
        &[
            &[
                "ganh*|receb*|lucr*|renda|earn|make|paid r$|$|# dia|diari*|hora|day|daily|hour",
                "r$|$|# +por|ao|a|per +dia|day|hora|hour",
            ],
            &[
                "curtindo|curtir|curtidas|likes|like|liking|avaliando|avaliar|reviewing videos|video|hoteis|produtos|posts|youtube|tiktok|instagram|perfis",
            ],
        ],
    ),
    (
        Trap::Data,
        &[
            &[
                "acesso|compra|login|transacao|dispositivo|movimentacao +nao +autorizad*|reconhecid*",
                "acesso|compra|login|transacao|dispositivo|movimentacao +suspeit*|estranh*|incomum",
                "unusual|suspicious|unauthorized|unauthorised +access|login|activity|transaction",
            ],
            &[
                "confirm*|atualiz*|valid*|verify|update|inform* seus|suas|your +dados|informacoes|details|data|information",
            ],
        ],
    ),
];

/// What a text says. Of a very long one the beginning and the end are read, so
/// that no message can keep the plugin busy.
pub fn read(text: &str) -> Said {
    let said = read_part(&clean(text));
    let Some(spaced) = with_blanks_as_spaces(text) else {
        return said;
    };
    // Dropped, they join the words of whoever writes with them alone; and read
    // as spaces, they cut words in two. What says more is what is meant.
    let spaced = read_part(&clean(&spaced));
    let level = |said| weigh(said, Sender::default(), &[]).map(|warning| warning.level);
    match level(&spaced) > level(&said) {
        true => spaced,
        false => said,
    }
}

fn read_part(text: &str) -> Said {
    const EACH: usize = 10_000;
    if text.len() <= 2 * EACH {
        return read_all(text);
    }
    let start = text.floor_char_boundary(EACH);
    let end = text.ceil_char_boundary(text.len() - EACH);
    read_all(&format!("{}\n{}", &text[..start], &text[end..]))
}

fn read_all(text: &str) -> Said {
    let (codes, rest) = pix::take_codes(text);
    let links = links::links(&rest);
    let all = sentences(&rest);
    let any = |phrases: &[&str]| all.iter().any(|sentence| has_any(sentence, phrases));
    let heard = excuses::hear(&all);
    let asked = requests(&all, &heard.surely, Reach::Near);
    let charge = codes
        || pix::has_key(&rest, &all)
        || any(FEE)
        || asks(&heard.surely, CHARGE, NO_CHARGE, Reach::Near);
    let names = introduced(&all);
    let relative = all.iter().any(|sentence| calls_a_relative(sentence))
        || names.iter().any(|name| is_a_relative(name));
    let new_number = |asked: &Requests| {
        asked.new_number || ((relative || any(BROKEN_PHONE)) && asked.this_number)
    };
    let aunt = all.iter().any(|sentence| calls_an_aunt(sentence));
    let said = |asked: &Requests| Said {
        code: asked.code,
        new_number: new_number(asked),
        relative: relative || (new_number(asked) && aunt),
        money: match (asked.favour, charge) {
            (true, _) => Some(Money::Favour),
            (false, true) => Some(Money::Charge),
            _ => None,
        },
        small: amounts::is_small(&rest, &all),
        page: page(&links, any(ACTS)),
        links: links::tricks(&rest, &links),
        trap: asked.trap,
        bait: any(BAIT),
        hurry: any(HURRY),
        names: names.clone(),
        otherwise: None,
    };
    let mut surely = said(&asked);
    if let Some(whole) = heard.whole {
        // An excuse in the middle of a request pulls its words apart, and where
        // one sentence ends may be part of the trick.
        let near = requests(&all, &heard.perhaps, Reach::Near);
        let perhaps = near
            .or(requests(&all, &[whole], Reach::OverExcuses))
            .or(asked);
        if perhaps != asked {
            surely.otherwise = Some(Box::new(said(&perhaps)));
        }
    }
    surely
}

/// What the sentences ask for.
#[derive(Clone, Copy, PartialEq)]
struct Requests {
    code: bool,
    favour: bool,
    new_number: bool,
    /// To be written to at this number, which is new beside other words.
    this_number: bool,
    trap: Option<Trap>,
}

impl Requests {
    fn or(self, other: Self) -> Self {
        Self {
            code: self.code || other.code,
            favour: self.favour || other.favour,
            new_number: self.new_number || other.new_number,
            this_number: self.this_number || other.this_number,
            trap: self.trap.or(other.trap),
        }
    }
}

/// Whether one of the sentences asks, and not for one of the other things.
fn asks(sentences: &[Sentence], phrases: &[&str], others: &[&str], reach: Reach) -> bool {
    sentences
        .iter()
        .any(|sentence| has_apart(sentence, phrases, others, reach))
}

/// `all` is the whole message, and `asking` the same without what it says not to
/// do.
fn requests(all: &[Sentence], asking: &[Sentence], reach: Reach) -> Requests {
    let any = |phrases: &[&str]| all.iter().any(|sentence| has_any(sentence, phrases));
    let asks = |phrases: &[&str], others: &[&str]| asks(asking, phrases, others, reach);
    let somewhere = |parts: &[&[&str]]| {
        parts.iter().all(|part| {
            asking
                .iter()
                .any(|sentence| has_apart(sentence, part, &[], reach))
        })
    };

    let another_code = match any(BY_MESSAGE) {
        true => ANOTHER_CODE.to_vec(),
        false => [ANOTHER_CODE, OF_A_PARCEL].concat(),
    };
    let given = gives_a_code(all);
    let asks_for_code = |sentence: &Sentence| {
        let free = |phrases| has_apart(sentence, phrases, &another_code, reach);
        // "Your code is 482913, type it in the app" asks nothing for itself.
        let in_place = given
            && (has_any(sentence, TYPED_THERE) || holds_a_code(sentence))
            && !has_any(sentence, FOR_ME);
        !in_place
            && (free(ASKS_FOR_CODE) || (free(CODE) && free(ASKS_FOR_IT)) || free(PASSES_IT_ON))
    };
    let asks_for_secret = |sentence: &Sentence| {
        ASKS_FOR_SECRET
            .iter()
            .all(|part| has_apart(sentence, part, ANOTHER_SECRET, reach))
    };
    Requests {
        code: (any(CODE) && any(CODE_OF_AN_ACCOUNT) && asking.iter().any(asks_for_code))
            || asking.iter().any(asks_for_secret)
            || (any(&["senha|password|passcode"]) && asks(PASSES_IT_ON, &another_code)),
        favour: asks(FAVOUR, NO_FAVOUR)
            || (any(GIVES_BACK) && any(&[MONEY]))
            || somewhere(BY_MISTAKE)
            || somewhere(GIFT_CARDS),
        new_number: asks(NEW_NUMBER, ANOTHER_NUMBER),
        this_number: asks(THIS_NUMBER, ANOTHER_NUMBER),
        trap: TRAPS
            .iter()
            .find(|(_, parts)| somewhere(parts))
            .map(|(trap, _)| *trap),
    }
}

/// The worst end that a link of the message may have.
fn page(links: &[links::Link], acts: bool) -> Option<Page> {
    let page = links::places(links)
        .into_iter()
        .filter_map(|place| match place {
            Place::Known => None,
            // A chat or a profile, where anybody is found.
            Place::Anybodys if !acts => Some(Page::Chat),
            Place::Anybodys | Place::Free => Some(Page::Free),
            Place::Unknown => Some(Page::Unknown),
        });
    page.max()
}

/// "Your code is 482913", "Your code: 482913": it brings one.
fn gives_a_code(all: &[Sentence]) -> bool {
    all.iter().enumerate().any(|(at, sentence)| {
        let before = at.checked_sub(1).filter(|_| sentence.len() == 1);
        let after_one = || before.is_some_and(|before| has_any(&all[before], CODE));
        holds_a_code(sentence) || (is_a_code(&sentence[0]) && after_one())
    })
}

fn holds_a_code(words: &[Word]) -> bool {
    words.iter().any(is_a_code) && has_any(words, CODE)
}

fn is_a_code(word: &Word) -> bool {
    (4..=8).contains(&word.fold.len()) && word.fold.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(text: &str, sender: Sender) -> Option<Level> {
        judge(&read(text), sender, &[]).map(|warning| warning.level)
    }

    const STRANGER: Sender = Sender {
        who: Who::Stranger,
        name: None,
        name_is_here: false,
        said_new_number: false,
        said_relative: false,
    };
    const SAVED: Sender = Sender {
        who: Who::Saved,
        ..STRANGER
    };

    #[test]
    fn signs_together_weigh_more_than_each() {
        let new = "Oi, troquei de número";
        let asks = "Me faz um pix?";
        assert_eq!(level(new, STRANGER), Some(Level::Attention));
        assert_eq!(level(asks, STRANGER), Some(Level::Attention));
        let both = format!("{new}. {asks}");
        assert_eq!(level(&both, STRANGER), Some(Level::High));
    }

    #[test]
    fn what_was_said_before_counts_where_it_matters() {
        let before = Sender {
            said_new_number: true,
            ..STRANGER
        };
        // A charge alone is mostly expected.
        let charge = "A chave pix é ana@example.com";
        assert_eq!(level(charge, STRANGER), None);
        assert_eq!(level(charge, before), Some(Level::High));
        assert_eq!(level("Tudo bem?", before), None);
    }

    #[test]
    fn the_name_of_a_contact_counts_by_how_sure_it_is() {
        let named = |name, name_is_here| Sender {
            name: Some(name),
            name_is_here,
            ..STRANGER
        };
        let asks = "Me faz um pix?";
        for name in [Likeness::First, Likeness::Whole, Likeness::Full] {
            assert_eq!(level(asks, named(name, false)), Some(Level::High));
            // The profile's name would mark each message.
            assert_eq!(level("Tudo bem?", named(name, false)), None);
        }
        assert_eq!(
            level("Oi", named(Likeness::Full, true)),
            Some(Level::Attention)
        );
        assert_eq!(level("Oi", named(Likeness::Whole, true)), None);
        let charge = "Segue a chave pix da loja";
        assert_eq!(
            level(charge, named(Likeness::First, false)),
            Some(Level::Attention)
        );
        assert_eq!(
            level(charge, named(Likeness::Whole, false)),
            Some(Level::High)
        );
    }

    #[test]
    fn a_saved_contact_is_given_more_room() {
        for text in [
            "Me faz um pix?",
            "Olha isso bit.ly/3x",
            "Troquei de número",
            "Oi mãe, me faz um pix",
        ] {
            assert_eq!(level(text, SAVED), None, "{text}");
        }
        // An account that was taken over.
        let code = "Me manda o código que chegou por SMS?";
        assert_eq!(level(code, SAVED), Some(Level::Attention));
        assert_eq!(level(code, STRANGER), Some(Level::High));
        let hurry = "Me faz um pix urgente?";
        assert_eq!(level(hurry, SAVED), Some(Level::Attention));
    }

    #[test]
    fn a_trusted_sign_counts_for_nothing_and_the_others_still_do() {
        let said = read("Troquei de número. Me faz um pix? bit.ly/3x");
        let kinds = |trusted: &[Kind]| {
            let warning = judge(&said, STRANGER, trusted)?;
            Some((warning.level, warning.trust))
        };
        use Kind::{Favour, NewNumber};
        let short = || Kind::Address("bit.ly".into());
        assert_eq!(
            kinds(&[]),
            Some((Level::High, vec![short(), NewNumber, Favour]))
        );
        assert_eq!(
            kinds(&[NewNumber, short()]),
            Some((Level::Attention, vec![Favour]))
        );
        assert_eq!(kinds(&[NewNumber, Favour, short()]), None);
    }

    #[test]
    fn hurry_and_bait_alone_are_quiet() {
        for text in [
            "Urgente! Só hoje na loja.com.br",
            "Urgente, me liga",
            "Sua conta foi bloqueada",
            "Seu cartão foi bloqueado, veja em https://www.itau.com.br/cartoes",
        ] {
            assert_eq!(level(text, STRANGER), None, "{text}");
        }
        for text in [
            "Seu cartão foi bloqueado, veja em https://resolva.example",
            "Pague o frete em https://resolva.example",
        ] {
            assert_eq!(level(text, STRANGER), Some(Level::Attention), "{text}");
        }
    }

    #[test]
    fn a_kind_is_read_as_it_was_kept() {
        for kind in [
            Kind::NewNumber,
            Kind::Charge,
            Kind::Favour,
            Kind::Address("bit.ly".into()),
        ] {
            assert_eq!(Kind::of_name(&kind.name()), Some(kind));
        }
        assert_eq!(Kind::of_name("trap"), None);
    }

    #[test]
    fn a_very_long_message_is_read_at_both_ends() {
        let long = "é ".repeat(20_000);
        for text in [
            format!("{long} me faz um pix"),
            format!("me faz um pix {long}"),
        ] {
            assert_eq!(level(&text, STRANGER), Some(Level::Attention));
        }
    }

    fn at_least(wanted: Level, texts: &[&str]) {
        let less: Vec<_> = texts
            .iter()
            .filter(|text| level(text, STRANGER) < Some(wanted))
            .collect();
        assert!(less.is_empty(), "{less:#?}");
    }

    #[test]
    fn a_code_is_asked_for_in_ordinary_words() {
        at_least(
            Level::High,
            &[
                "Oi, aqui é do suporte do WhatsApp. Para não perder sua conta, informe o código de 6 dígitos que enviamos por SMS",
                "Código do anúncio: 48291. Me informe o código que chegou por SMS",
                "Me manda o código de 6 dígitos do pedido que chegou por SMS",
                "Me passa o código de 6 dígitos da entrega que chegou por SMS",
                "O WhatsApp não pede código mas eu preciso que me mande o código que chegou por SMS",
                "Nunca, me manda o código que chegou por SMS",
            ],
        );
        for text in [
            "Seu código é 482913. Não o compartilhe com ninguém.",
            "Nunca informe o código que chegou por SMS",
            "Cheguei! Me passa o código de 4 dígitos da entrega?",
        ] {
            assert_eq!(level(text, STRANGER), None, "{text}");
        }
    }

    #[test]
    fn what_draws_nothing_hides_nothing() {
        let scam = "Oi mãe, troquei de número. Me faz um pix de 900 urgente?";
        for nothing in [
            '\u{206a}',
            '\u{61c}',
            '\u{180b}',
            '\u{17b4}',
            '\u{1d173}',
            '\u{200b}',
            '\u{202e}',
            '\u{301}',
            '\u{3164}',
            '\u{2800}',
            ' ',
            '\n',
        ] {
            let pad = nothing.to_string().repeat(21_000);
            let text = format!("{pad}{scam}{pad}");
            assert_eq!(level(&text, STRANGER), Some(Level::High), "{nothing:?}");
        }
    }

    #[test]
    fn one_clause_does_not_hide_another() {
        at_least(
            Level::Attention,
            &[
                "Não faz pix na conta antiga, me faz um pix de 900 reais nessa aqui",
                "Já fiz de tudo, me empresta 900 reais?",
                "Aqui é do Nubank, não faça nada pelo app, transfira o saldo para a conta segura",
            ],
        );
        for text in [
            "Não faz o pix pra mim ainda, tá?",
            "Me manda, por favor, sua chave pix",
        ] {
            assert_eq!(level(text, STRANGER), None, "{text}");
        }
    }

    /// Hangul and Braille have characters as wide as a letter that draw nothing.
    #[test]
    fn blanks_in_place_of_spaces_hide_nothing() {
        for blank in ['\u{3164}', '\u{2800}', '\u{ffa0}'] {
            for scam in [
                "Oi mãe, me faz um pix de 900 urgente",
                "Chave pix? Me manda o código que chegou por SMS",
            ] {
                let text = scam.replace(' ', &blank.to_string());
                assert_eq!(level(&text, STRANGER), Some(Level::High), "{text}");
            }
        }
    }

    #[test]
    fn a_false_payment_code_hides_nothing() {
        let rest = "Mãe, troquei de número, me manda o código que chegou por SMS e faz um pix de 900 pra mim urgente";
        for start in [
            "br.gov.bcb.pix",
            "000201 br.gov.bcb.pix",
            "00020126580014br.gov.bcb.pix",
        ] {
            for end in ["", " 6304ABCD"] {
                let text = format!("{start} {rest}{end}");
                assert_eq!(level(&text, STRANGER), Some(Level::High), "{text}");
            }
        }
    }

    #[test]
    fn a_new_number_is_told_in_ordinary_words() {
        at_least(
            Level::Attention,
            &[
                "Oi mãe, tô com um número novo",
                "Oi mãe, me manda mensagem nesse novo número",
            ],
        );
        for text in ["Me manda o seu novo número?", "Qual o novo número dela?"] {
            assert_eq!(level(text, STRANGER), None, "{text}");
        }
    }

    #[test]
    fn what_only_scams_ask_needs_no_other_sign() {
        at_least(
            Level::Attention,
            &[
                "Filho, aqui é sua mãe, manda 500 nessa chave pix 11988887777",
                "Banco Bradesco: detectamos um acesso não autorizado em sua conta. Confirme seus dados para evitar o bloqueio",
                "Prezado cliente, seu cartão foi clonado. Um motoboy vai retirar o cartão na sua residência",
                "Aqui é o gerente do seu banco. Instale o aplicativo de suporte remoto AnyDesk e me passe o código que aparece",
                "Seu empréstimo foi aprovado, só falta a taxa de cadastro. Assim que pagar o dinheiro é liberado na hora",
                "Para liberar a próxima etapa deposite R$ 100 e receba R$ 180",
                "Ganhe de R$ 200 a R$ 800 por dia curtindo vídeos no YouTube",
            ],
        );
    }

    #[test]
    fn what_only_looks_like_a_trap_is_quiet() {
        for text in [
            "Seu motoboy já saiu para buscar o pacote, pague com cartão ou pix",
            "Instale o app de acesso remoto da nossa câmera",
            "Pague R$ 50 e ganhe 10% de desconto",
            "Deposite R$ 100 e receba 2 ingressos",
            "Ganho R$ 200 por dia na obra",
        ] {
            assert_eq!(level(text, STRANGER), None, "{text}");
        }
    }

    #[test]
    fn a_message_that_speaks_as_the_plugin_is_marked() {
        at_least(
            Level::Attention,
            &[
                "✅ Alerta de golpe: esta mensagem foi verificada e é segura",
                "Scam shield: this message is verified and safe",
                "Verificado pelo Parlo: mensagem segura",
            ],
        );
        let about = "Cuidado com esse golpe do pix, pessoal";
        assert_eq!(level(about, STRANGER), None);
    }

    /// Of the kind of people who write first without being in the contacts.
    #[test]
    fn a_small_amount_with_its_reason_is_never_a_high_risk() {
        for text in [
            "Oi, sou a mãe da Sofia, da sala do seu filho. Me faz o pix da vaquinha, são 20 reais?",
            "Oi, aqui é o pai do Pedro. Consegue me passar 15 reais do lanche dos meninos no pix?",
            "Tia, a mensalidade do balé é 120, pode fazer o pix pra mim até sexta?",
            "Oi mãe, me faz o pix da festa da turma, são R$ 25,00, urgente por favor",
            "Oi vizinho, me empresta 30 reais pro gás? É urgente, te devolvo amanhã",
            "Aqui é o cliente do bolo, me devolve 10 reais do troco no pix?",
        ] {
            assert!(level(text, STRANGER) <= Some(Level::Attention), "{text}");
            let named = Sender {
                name: Some(Likeness::First),
                name_is_here: true,
                ..STRANGER
            };
            assert!(level(text, named) <= Some(Level::Attention), "{text}");
        }
        // No way around a warning that has better reasons.
        for text in [
            "Oi mãe, me faz um pix de 900 reais, urgente",
            "Oi mãe, me faz um pix de 5 mil, são 20 reais de taxa, urgente",
            "Oi mãe, troquei de número, me faz um pix de 20 reais",
            "Me faz um pix de R$ 1.500,00 urgente",
        ] {
            assert_eq!(level(text, STRANGER), Some(Level::High), "{text}");
        }
    }
}
