//! The addresses in a text, and what is wrong with them. Nothing is opened:
//! only the letters are looked at.

use std::net::Ipv4Addr;
use std::sync::OnceLock;

use crate::brands::{
    ANYBODYS, BAIT, BRANDS, Brand, COMMON, ENDINGS, FREE, HOSTING, Kind, NEIGHBOURS, SHORTENERS,
    UNPROVEN,
};
use crate::words::{fold, latin_twin};

/// An address in a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    start: usize,
    end: usize,
    /// In lowercase, as it was written: without a port, and without what
    /// stands before an `@`.
    pub host: String,
    /// What stands before an `@`, which no browser opens.
    before: Option<String>,
    /// It begins with `http://` or `https://`.
    whole: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trick {
    /// Shows one address and opens another.
    Deceives,
    /// Letters of one alphabet that pass for another's.
    Disguised,
    /// Looks like this brand's, and is not one of its addresses.
    Imitates(&'static str),
    /// A bare IP address.
    Number,
    Shortened,
}

/// Something wrong with a link, and the address to show for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub trick: Trick,
    pub address: String,
}

/// No honest message has more, and each costs a look at every brand.
const MOST: usize = 40;

pub fn links(text: &str) -> Vec<Link> {
    let mut all = Vec::new();
    let mut from = 0;
    for piece in text.split_inclusive(ends_link) {
        let start = from;
        from += piece.len();
        let piece = piece.trim_end_matches(ends_link);
        if let Some(link) = link(piece, start) {
            all.push(link);
            if all.len() == MOST {
                break;
            }
        }
    }
    all
}

fn ends_link(char: char) -> bool {
    char.is_whitespace()
        || matches!(
            char,
            '<' | '>' | '(' | ')' | '[' | ']' | '"' | '|' | ',' | ';'
        )
}

fn link(piece: &str, start: usize) -> Option<Link> {
    let lower = piece.to_ascii_lowercase();
    let scheme = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| Some((lower.find(scheme)?, scheme.len())))
        .min();
    let whole = scheme.is_some();
    let (skipped, length) = scheme.unwrap_or_else(|| (glued(piece), 0));
    let start = start + skipped;
    let address = &piece[skipped + length..];
    let end = address.find(['/', '\\', '?', '#']).unwrap_or(address.len());
    let (before, host) = match address[..end].rsplit_once('@') {
        // An e-mail address.
        Some(_) if !whole => return None,
        Some((before, host)) => (Some(before.to_lowercase()), host),
        None => (None, &address[..end]),
    };
    let host = match host.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => host,
        _ => host,
    };
    let host = host
        .trim_end_matches(|char: char| !char.is_alphanumeric())
        .to_lowercase();
    // No name longer than this leads anywhere.
    if host.is_empty() || host.len() > 253 || (!whole && !stands_alone(&host)) {
        return None;
    }
    Some(Link {
        start,
        end: start + length + address.len(),
        host,
        before,
        whole,
    })
}

/// Where an address without `http://` begins in a piece that has more before it:
/// `Veja:bit.ly/3x`.
fn glued(piece: &str) -> usize {
    let end = piece.find(['/', '\\', '?', '#']).unwrap_or(piece.len());
    let head = piece[..end].trim_end_matches(|char: char| !char.is_alphanumeric());
    let mut from = 0;
    let mut chars = head.char_indices().peekable();
    while let Some((at, char)) = chars.next() {
        let letter = chars.peek().is_some_and(|(_, next)| next.is_alphabetic());
        let belongs = match char {
            ':' => !letter,
            '.' | '-' | '_' | '@' => at > from,
            _ => char.is_alphanumeric(),
        };
        if !belongs {
            from = at + char.len_utf8();
        }
    }
    from
}

/// Whether this is an address also without `http://`, and not "e.g." or
/// "fim.começo".
fn stands_alone(host: &str) -> bool {
    let Some((name, ending)) = host.rsplit_once('.') else {
        return false;
    };
    ENDINGS.contains(&ending)
        && name.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|char| char.is_alphanumeric() || char == '-')
        })
}

/// Whose an address is, as far as the lists know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A known service's own.
    Known,
    /// A chat or a profile at a known service.
    Anybodys,
    /// A form or a page at a known service, which anybody makes.
    Free,
    Unknown,
}

/// The places the links of a text lead to.
pub fn places(links: &[Link]) -> Vec<Place> {
    links.iter().map(|link| place(&link.host)).collect()
}

/// What is wrong with the links of a text, each trick once.
pub fn tricks(text: &str, links: &[Link]) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    let mut add = |trick, link: &Link| {
        if !found.iter().any(|known| known.trick == trick) {
            found.push(Found {
                trick,
                address: shown(&link.host),
            });
        }
    };
    for (at, link) in links.iter().enumerate() {
        let shows_another = at.checked_sub(1).is_some_and(|before| {
            let label = &links[before];
            link.whole
                && labels(&text[label.end..link.start])
                && place(&link.host) == Place::Unknown
                && site(&label.host) != site(&link.host)
        });
        if shows_another || link.before.as_deref().is_some_and(passes_for_a_host) {
            add(Trick::Deceives, link);
        }
        let host = written_out(&link.host);
        if disguised(&host) {
            add(Trick::Disguised, link);
        }
        if let Some(brand) = imitated(&host) {
            add(Trick::Imitates(brand.name), link);
        }
        if is_number(&link.host) {
            add(Trick::Number, link);
        }
        if SHORTENERS.contains(&link.host.strip_prefix("www.").unwrap_or(&link.host)) {
            add(Trick::Shortened, link);
        }
    }
    found.sort_by_key(|found| found.trick);
    found
}

/// Whether what stands between two links makes the first the label of the
/// second: `a.com <http://b.com>`, `[a.com](http://b.com)`.
fn labels(between: &str) -> bool {
    between.contains(['<', '(', '['])
        && between
            .chars()
            .all(|char| char.is_whitespace() || matches!(char, '<' | '(' | '[' | ']' | ')'))
}

fn passes_for_a_host(before: &str) -> bool {
    let token = |brand: &Brand| before.contains(brand.token);
    before.contains('.') || BRANDS.iter().any(token)
}

/// The address as a band shows it: nothing in it can turn the text around it,
/// pass for a sentence or fill the band.
fn shown(host: &str) -> String {
    const MOST: usize = 48;
    let mut shown: String = host
        .chars()
        .map(
            |char| match char.is_alphanumeric() || matches!(char, '.' | '-') {
                true => char,
                false => '?',
            },
        )
        .take(MOST)
        .collect();
    if host.chars().count() > MOST {
        shown.push('…');
    }
    shown
}

fn is_under(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

fn place(host: &str) -> Place {
    let under = |domain: &&str| is_under(host, domain);
    if FREE.iter().any(under) {
        return Place::Free;
    }
    if ANYBODYS.iter().any(under) {
        return Place::Anybodys;
    }
    let of_brand = |brand: &Brand| brand.domains.iter().any(under);
    match COMMON.iter().any(under) || BRANDS.iter().any(of_brand) {
        true => Place::Known,
        false => Place::Unknown,
    }
}

/// Whether the address may be a brand's. Nobody showed that it is: it is not
/// called an imitation, and nothing more.
fn may_be_theirs(host: &str) -> bool {
    UNPROVEN.iter().any(|domain| is_under(host, domain))
        || BRANDS.iter().any(|brand| is_abroad(brand, host))
}

/// `amazon.de`, `amazon.co.uk`. Not the countries whose endings are free, or
/// sold as something else.
fn is_abroad(brand: &Brand, host: &str) -> bool {
    const ANYBODYS: [&str; 10] = ["cc", "cf", "ga", "gq", "me", "ml", "pw", "tk", "to", "ws"];
    let (name, ending) = split(host);
    brand.kind == Kind::Worldwide
        && name.rsplit('.').next() == Some(brand.token)
        && ending
            .rsplit('.')
            .next()
            .is_some_and(|country| country.len() == 2 && !ANYBODYS.contains(&country))
}

/// The names of a host, and the ending under which anybody can have one.
fn split(host: &str) -> (&str, &str) {
    const SECOND: [&str; 17] = [
        "ac", "adv", "app", "art", "blog", "co", "com", "edu", "gob", "gov", "ind", "jus", "me",
        "net", "org", "srv", "tv",
    ];
    let hosting = HOSTING
        .iter()
        .find(|ending| is_under(host, ending) && host.len() > ending.len());
    if let Some(ending) = hosting {
        let name = &host[..host.len() - ending.len() - 1];
        return (name, &host[name.len() + 1..]);
    }
    let Some((name, ending)) = host.rsplit_once('.') else {
        return (host, "");
    };
    if ending.len() == 2
        && let Some((first, second)) = name.rsplit_once('.')
        && SECOND.contains(&second)
    {
        return (first, &host[first.len() + 1..]);
    }
    (name, ending)
}

/// The part that one owner has: `loja.com.br` of `www.loja.com.br`.
fn site(host: &str) -> &str {
    let (name, _) = split(host);
    let own = name.rfind('.').map_or(0, |dot| dot + 1);
    &host[own..]
}

/// The brand that an address pretends to be of.
fn imitated(host: &str) -> Option<&'static Brand> {
    if place(host) != Place::Unknown || may_be_theirs(host) || is_number(host) {
        return None;
    }
    let (name, _) = split(host);
    let (before, own) = name.rsplit_once('.').unwrap_or(("", name));
    let before: Vec<Part> = before.split(['.', '-']).filter_map(Part::new).collect();
    let own_parts: Vec<Part> = own.split('-').filter_map(Part::new).collect();
    let joined = own.replace('-', "");
    let inner = format!(".{host}");
    BRANDS
        .iter()
        .zip(&looks().brands)
        .find_map(|(brand, token)| {
            // `itau.com.br.entrar.com`, where only the end counts.
            let inside =
                |domain: &&str| domain.contains('.') && inner.contains(&format!(".{domain}."));
            // `bradesco.atendimento.net`, `bradesco-seguro.exemplo.com`.
            let before_a_name = || {
                before.iter().any(|part| part.look == *token)
                    && before.iter().chain(&own_parts).any(|part| part.bait)
            };
            // `itau-com-br`, `gov-br`.
            let with_ending = || {
                let rest = joined.strip_prefix(brand.token);
                matches!(rest, Some("combr")) || (brand.token == "govbr" && own.contains("gov-br"))
            };
            let imitates = brand.domains.iter().any(inside)
                || own_parts
                    .iter()
                    .any(|part| part.imitates(brand, token, &own_parts))
                || with_ending()
                || before_a_name();
            imitates.then_some(brand)
        })
}

/// What stands between two dots or dashes of an address.
struct Part<'a> {
    raw: &'a str,
    look: String,
    bait: bool,
}

impl<'a> Part<'a> {
    fn new(raw: &'a str) -> Option<Self> {
        (!raw.is_empty()).then(|| Self {
            raw,
            look: look(raw),
            bait: is_bait(raw),
        })
    }

    /// `token` is how the brand looks, and `all` the whole name this is of.
    fn imitates(&self, brand: &Brand, token: &str, all: &[Self]) -> bool {
        if NEIGHBOURS.contains(&fold(self.raw).as_str()) {
            return false;
        }
        let word = brand.kind == Kind::Word;
        if self.look == token {
            // "caixa.site" may be anybody's, and "c4ixa.site" nobody's.
            return !word || self.raw != brand.token || all.iter().any(|part| part.bait);
        }
        // `nubankcartoes`, `meuitau24h`.
        let beside = |rest: Option<&str>| rest.is_some_and(is_bait);
        beside(self.look.strip_prefix(token))
            || beside(self.look.strip_suffix(token))
            || (!word && brand.token.len() >= 6 && one_slip(&self.look, token))
    }
}

/// The lists as they [`look`], worked out once.
struct Looks {
    brands: Vec<String>,
    bait: Vec<String>,
}

fn looks() -> &'static Looks {
    static LOOKS: OnceLock<Looks> = OnceLock::new();
    LOOKS.get_or_init(|| Looks {
        brands: BRANDS.iter().map(|brand| look(brand.token)).collect(),
        bait: BAIT.iter().map(|word| look(word)).collect(),
    })
}

/// Whether this is made of nothing but what fraud writes beside a brand, and
/// numbers.
fn is_bait(rest: &str) -> bool {
    fn all(rest: &str) -> bool {
        let words = &looks().bait;
        rest.is_empty()
            || words
                .iter()
                .any(|word| rest.strip_prefix(word.as_str()).is_some_and(all))
    }
    let digits = |char: char| char.is_ascii_digit();
    let word = look(rest.trim_end_matches('h').trim_matches(digits));
    !rest.is_empty() && (all(&word) || all(&look(rest)))
}

/// What a word looks like at a glance: letters that are mistaken for each other
/// become the same one.
fn look(word: &str) -> String {
    fold(word)
        .replace("rn", "m")
        .replace("vv", "w")
        .chars()
        .map(|char| match latin_twin(char).unwrap_or(char) {
            '0' => 'o',
            '1' | 'l' | 'j' => 'i',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            char => char,
        })
        .collect()
}

/// Whether one letter was changed, added, left out or swapped with the next.
fn one_slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let same = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[same..], &b[same..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a == &b[1..],
        std::cmp::Ordering::Greater => &a[1..] == b,
        std::cmp::Ordering::Equal => {
            a.is_empty()
                || a[1..] == b[1..]
                || (a.len() > 1 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..])
        }
    }
}

/// Whether the letters of the address pass for others. Accents do not, nor
/// does an address wholly in another alphabet, unless all of it looks Latin.
fn disguised(host: &str) -> bool {
    host.split('.').any(|label| {
        let odd = |char: char| !char.is_alphanumeric() && !matches!(char, '-' | '_');
        if label.chars().any(odd) {
            return true;
        }
        let letters = || label.chars().filter(|char| char.is_alphabetic());
        let other = |char: char| latin_twin(char).is_some();
        let latin = letters().any(|char| fold(&char.to_string()).is_ascii());
        let of_latin_look = letters().any(other);
        of_latin_look && (latin || letters().all(other))
    })
}

/// The host with its `xn--` labels as they are drawn. One that cannot be read
/// stays as it is.
fn written_out(host: &str) -> String {
    let labels = host.split('.').map(|label| {
        let coded = label.strip_prefix("xn--").and_then(punycode);
        coded.unwrap_or_else(|| label.to_owned())
    });
    labels.collect::<Vec<_>>().join(".")
}

/// RFC 3492, decoding only.
fn punycode(coded: &str) -> Option<String> {
    let (plain, coded) = coded.rsplit_once('-').unwrap_or(("", coded));
    let mut letters: Vec<char> = plain.chars().collect();
    let (mut code, mut at, mut bias) = (128_u32, 0_u32, 72_u32);
    let mut digits = coded.bytes();
    while digits.len() > 0 {
        let before = at;
        let mut weight = 1_u32;
        for step in (36..).step_by(36) {
            let digit = match digits.next()? {
                byte @ b'a'..=b'z' => byte - b'a',
                byte @ b'0'..=b'9' => byte - b'0' + 26,
                _ => return None,
            };
            let digit = u32::from(digit);
            at = at.checked_add(digit.checked_mul(weight)?)?;
            let least = u32::saturating_sub(step, bias).clamp(1, 26);
            if digit < least {
                break;
            }
            weight = weight.checked_mul(36 - least)?;
        }
        let length = u32::try_from(letters.len()).ok()? + 1;
        let mut delta = (at - before) / if before == 0 { 700 } else { 2 };
        delta += delta / length;
        bias = 0;
        while delta > 455 {
            delta /= 35;
            bias += 36;
        }
        bias += 36 * delta / (delta + 38);
        code = code.checked_add(at / length)?;
        at %= length;
        letters.insert(at as usize, char::from_u32(code)?);
        at += 1;
    }
    Some(letters.into_iter().collect())
}

/// Whether the host is a number of the open internet: `8.8.8.8`, and the ways
/// to hide one that browsers take, `0x08080808` and `134744072`. A router's
/// `192.168.0.1` is nobody's trap.
fn is_number(host: &str) -> bool {
    let parts: Option<Vec<u64>> = host
        .split('.')
        .map(|part| {
            if let Some(hex) = part.strip_prefix("0x") {
                return u64::from_str_radix(hex, 16).ok();
            }
            part.bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect();
    let Some(parts) = parts.filter(|parts| matches!(parts.len(), 1..=4)) else {
        return false;
    };
    let (Some((&last, first)), true) = (
        parts.split_last(),
        parts.iter().all(|part| *part <= u64::from(u32::MAX)),
    ) else {
        return false;
    };
    let mut number = last;
    for (at, part) in first.iter().enumerate() {
        if *part > 255 {
            return false;
        }
        number += part << (24 - 8 * at);
    }
    let Ok(number) = u32::try_from(number) else {
        return false;
    };
    let number = Ipv4Addr::from(number);
    !(number.is_private() || number.is_loopback() || number.is_link_local())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<Trick> {
        tricks(text, &links(text))
            .into_iter()
            .map(|found| found.trick)
            .collect()
    }

    fn hosts(text: &str) -> Vec<String> {
        links(text).into_iter().map(|link| link.host).collect()
    }

    #[test]
    fn an_address_is_found_wherever_it_stands() {
        assert_eq!(
            hosts("Veja:https://Loja.com.br:443/x?a=b, *www.b.com*, c.com.br. Ok"),
            ["loja.com.br", "www.b.com", "c.com.br"]
        );
        for none in [
            "ana@itau.com.br",
            "Oi.tudo bem? 1.500 v1.2.3",
            "fim.Começo e.g. etc...",
            "https://",
        ] {
            assert_eq!(hosts(none), [""; 0], "{none}");
        }
        // Only the last "@" counts, and a backslash ends the host as a slash.
        assert_eq!(hosts("https://itau.com.br@x.ru/a@b"), ["x.ru"]);
        assert_eq!(hosts("https://x.ru\\@itau.com.br"), ["x.ru"]);
    }

    #[test]
    fn a_brands_own_addresses_are_quiet() {
        for own in [
            "https://www.itau.com.br/cartoes",
            "https://banco.bradesco/html",
            "https://internetbanking.caixa.gov.br",
            "https://www.amazon.de/dp/1",
            "https://www.amazon.co.uk",
            "https://rastreamento.correios.com.br/app",
            "https://itau.gupy.io/jobs",
            "https://apple.stackexchange.com",
            "https://acesso.gov.br",
        ] {
            assert_eq!(found(own), [], "{own}");
        }
    }

    #[test]
    fn a_word_that_only_has_a_brand_in_it_is_quiet() {
        for other in [
            "uberlandia.com.br",
            "portal.amazonas.com.br",
            "assistenciaapple.com.br",
            "correio24horas.com.br",
            "caixademusica.com.br",
            "finance.com",
            "paypay.ne.jp/",
            "claro.design",
            "clarosom.com.br",
            "vivobem.com.br",
            "minted.com",
            "morton.com",
        ] {
            assert_eq!(found(&format!("https://{other}")), [], "{other}");
        }
    }

    #[test]
    fn an_imitation_is_told_by_its_brand() {
        for (address, brand) in [
            ("itau-seguranca.com", "Itaú"),
            ("itau.com.br.acesso-conta.com", "Itaú"),
            ("itau-com-br.xyz", "Itaú"),
            ("nubank.site", "Nubank"),
            ("nubamk.com.br", "Nubank"),
            ("nubankcartoes.com", "Nubank"),
            ("bradesc0.com.br", "Bradesco"),
            ("bradesco.atendimento.net", "Bradesco"),
            ("rnercadolivre.com.br", "Mercado Livre"),
            ("caixa-auxilio.com", "Caixa"),
            ("correios-rastreio.com", "Correios"),
            ("amazon-login.vercel.app", "Amazon"),
            ("paypa1.com", "PayPal"),
            ("amazon.tk", "Amazon"),
            ("gov-br.site", "gov.br"),
            ("itaú.com.br", "Itaú"),
        ] {
            let text = format!("https://{address}/a");
            assert_eq!(found(&text), [Trick::Imitates(brand)], "{address}");
        }
    }

    #[test]
    fn letters_of_another_alphabet_are_seen_also_in_code() {
        // "pаypal.com" with a Cyrillic "а", as drawn and as coded.
        for text in ["https://p\u{430}ypal.com", "https://xn--pypal-4ve.com"] {
            assert_eq!(
                found(text),
                [Trick::Disguised, Trick::Imitates("PayPal")],
                "{text}"
            );
        }
        // Wholly Cyrillic, and all of it looks Latin: "аррӏе".
        assert!(found("https://xn--80ak6aa92e.com").contains(&Trick::Disguised));
        // Plain Russian, Portuguese and German.
        for text in [
            "https://пример.рф",
            "https://pão.com.br",
            "https://xn--mnchen-3ya.de",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
        assert_eq!(punycode("mnchen-3ya").unwrap(), "münchen");
        assert_eq!(
            punycode("ihqwcrb4cv8a8dqg056pqjye").unwrap(),
            "他们为什么不说中文"
        );
        // Nonsense neither loops nor overflows.
        assert_eq!(punycode("99999999999999999999"), None);
    }

    #[test]
    fn a_text_that_shows_one_address_and_opens_another() {
        for text in [
            "https://www.itau.com.br@golpe.example/login",
            "[www.loja.com.br](https://golpe.example)",
            "www.loja.com.br <https://golpe.example/a>",
            "https://loja.com.br (http://golpe.example)",
        ] {
            assert_eq!(found(text), [Trick::Deceives], "{text}");
        }
        for text in [
            "[www.loja.com.br](https://loja.com.br/a)",
            "loja.com.br (https://instagram.com/loja)",
            "loja.com.br e https://outra.com.br",
            "http://admin:senha@casa.example",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    #[test]
    fn a_number_is_one_however_it_is_written() {
        for text in [
            "http://185.12.44.9/boleto",
            "http://0xb90c2c09/",
            "http://3104582665",
            "https://185.12.44.9:8080",
        ] {
            assert_eq!(found(text), [Trick::Number], "{text}");
        }
        for text in [
            "http://192.168.0.1",
            "http://127.0.0.1:3000",
            "versão 1.2.3.4",
        ] {
            assert_eq!(found(text), [], "{text}");
        }
    }

    #[test]
    fn only_short_links_of_anybody_count() {
        assert_eq!(found("bit.ly/3x"), [Trick::Shortened]);
        assert_eq!(found("https://youtu.be/a https://wa.me/1"), []);
    }

    #[test]
    fn what_is_shown_cannot_pass_for_a_sentence() {
        assert_eq!(shown("a\u{202e}b.com"), "a?b.com");
        assert_eq!(shown(&"a".repeat(99)).chars().count(), 49);
    }

    #[test]
    fn an_address_is_seen_right_after_a_mark() {
        assert_eq!(hosts("Veja:bit.ly/3x"), ["bit.ly"]);
        assert_eq!(hosts("Link:nubank-login.com"), ["nubank-login.com"]);
        assert_eq!(hosts("Link=>nubank-login.com*"), ["nubank-login.com"]);
        assert_eq!(hosts("loja.com.br:8080/a"), ["loja.com.br"]);
    }

    /// Each was called an imitation, and is the brand's: see `SOURCES.md`.
    #[test]
    fn the_other_addresses_of_the_brands_are_theirs() {
        for own in [
            "itaucard.com.br",
            "serasalimpanome.com.br",
            "bradescocartoes.com.br",
            "g1.globo.com",
            "noticias.uol.com.br",
            "www.tjsp.jus.br",
            "itau.cl",
            "santandernet.com.br",
            "c6bank.info",
            "c6bank.com",
            "pagseguro.com",
            "sicoobcard.com.br",
            "sicoobnet.com.br",
            "paypal-communication.com",
            "hsbcnet.com",
            "binance.net",
            "livelofidelidade.com.br",
            "mercadolibre.com",
            "magalupay.com.br",
            "shope.ee",
            "americanas.io",
            "dhlparcel.nl",
            "dhl-news.com",
            "netflix.shop",
            "evri.link",
            "e-zpass.net",
            "tescobank.com",
            "securenorton.com",
            "olxbr.com",
            "casasbahia.com",
            "minhaclaro.com.br",
            "claropay.com.br",
            "vivopay.com.br",
            "serasa.me",
            "google.org",
            "login.microsoftonline.com",
            "microsoftsupport.com",
            "bradescard.com.br",
            "nu.com.co",
            "bofa.com",
            "chase.co.uk",
            "metamail.com",
        ] {
            let text = format!("https://{own}/a");
            assert_eq!(found(&text), [], "{own}");
            assert_eq!(place(own), Place::Known, "{own}");
        }
    }

    #[test]
    fn what_nobody_proved_is_neither_an_imitation_nor_known() {
        for unproven in [
            "enel.com",
            "royalmail.co.uk",
            "instagr.am",
            "apple.news",
            "netflix.net",
            "claro.com",
            "americanas.com",
            "goo.gl",
            "tesco.ie",
            "amazon.de",
            "binance.info",
            "mercadolibre.com.ar",
        ] {
            assert_eq!(found(&format!("https://{unproven}/a")), [], "{unproven}");
            assert_eq!(place(unproven), Place::Unknown, "{unproven}");
        }
        assert_eq!(found("https://ifood.com/a"), [Trick::Imitates("iFood")]);
    }

    #[test]
    fn where_anybody_publishes_is_never_known() {
        for anybodys in [
            "telegra.ph",
            "telegram.dog",
            "t.me",
            "sites.google.com",
            "docs.google.com",
            "github.com",
            "www.facebook.com",
            "instagram.com",
            "wa.me",
            "chat.whatsapp.com",
            "youtu.be",
        ] {
            assert_eq!(found(&format!("https://{anybodys}/a")), [], "{anybodys}");
            let free = ["telegra.ph", "sites.google.com", "docs.google.com"].contains(&anybodys);
            let wanted = if free { Place::Free } else { Place::Anybodys };
            assert_eq!(place(anybodys), wanted, "{anybodys}");
        }
    }
}
