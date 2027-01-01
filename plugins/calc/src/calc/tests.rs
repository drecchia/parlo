use std::time::{Duration, Instant};

use super::*;

fn calc(text: &str, locale: &str) -> Option<Calculation> {
    calculate(text, Format::of(locale), 2)
}

#[track_caller]
fn gives(text: &str, pt: &str, en: &str) {
    for (locale, expected) in [("pt-BR", pt), ("en", en)] {
        let found = calc(text, locale).map(|done| done.result);
        assert_eq!(found.as_deref(), Some(expected), "{text} in {locale}");
    }
}

#[track_caller]
fn both(text: &str, pt: &str, en: &str) {
    for (locale, expected) in [("pt-BR", pt), ("en", en)] {
        let found = calc(text, locale).map(|done| done.both);
        assert_eq!(found.as_deref(), Some(expected), "{text} in {locale}");
    }
}

#[test]
fn the_examples_of_the_ticket() {
    gives("1250*0,9", "1.125,00", "1,125.00");
    gives("1250*0.9", "1.125,00", "1,125.00");
    gives("1250-10%", "1.125", "1,125");
    gives("15% of 800", "120", "120");
    gives("15% de 800", "120", "120");
    gives("R$ 1.250,00 * 3", "R$ 3.750,00", "R$ 3,750.00");
    gives("0,1+0,2", "0,30", "0.30");
    gives("0.1+0.2", "0,30", "0.30");
    both("1250*0,9", "1250 × 0,9 = 1.125,00", "1250 × 0.9 = 1,125.00");
    let tenth = calculate("0,1+0,2", Format::of("pt-BR"), 1);
    assert_eq!(tenth.unwrap().result, "0,3");
}

#[test]
fn signs_bind_as_in_mathematics() {
    for (text, result) in [
        ("2+3*4", "14"),
        ("(2+3)*4", "20"),
        ("10-3-2", "5"),
        ("100/10/2", "5"),
        ("2^3^2", "512"),
        ("-2^2+0", "-4"),
        ("(-2)^2", "4"),
        ("2^-1", "0.50"),
        ("5*-3", "-15"),
        ("0^0", "1"),
        ("10/4", "2.50"),
        ("1/3*3", "1"),
        ("6 × 4 ÷ 3 − 1", "7"),
        ("((((1))))+1", "2"),
    ] {
        assert_eq!(calc(text, "en").unwrap().result, result, "{text}");
    }
}

#[test]
fn a_percentage_is_of_what_it_is_added_to() {
    for (text, result) in [
        ("200+10%", "220"),
        ("100+10%+10%", "121"),
        ("200-(5%+5%)", "180"),
        ("10%+5%", "0.15"),
        ("1250*10%", "125"),
        ("10% of 20% of 800", "16"),
        ("15% of 800 + 10", "130"),
        ("50 / 10%", "500"),
        ("1000+-10%", "900"),
    ] {
        assert_eq!(calc(text, "en").unwrap().result, result, "{text}");
    }
}

#[test]
fn money_stays_money_as_it_was_written() {
    gives("R$1.250,00-10%", "R$1.125,00", "R$1,125.00");
    gives("15% de R$ 800", "R$ 120,00", "R$ 120.00");
    gives("R$ 100 + 50", "R$ 150,00", "R$ 150.00");
    gives("r$ 2 + R$3", "r$ 5,00", "r$ 5.00");
    gives("R$ 10 - R$ 15", "-R$ 5,00", "-R$ 5.00");
    gives("$5*3", "$15,00", "$15.00");
    gives("US$ 5*3", "US$ 15,00", "US$ 15.00");
    gives("€ 10 / 4", "€ 2,50", "€ 2.50");
    // How many times.
    gives("R$ 10 / R$ 4", "2,50", "2.50");
    for text in [
        "R$ 1 + US$ 1",
        "R$ 2 * R$ 3",
        "R$ 2 ^ 2",
        "2 ^ R$ 2",
        "10 / R$ 2",
        "R$ 10%+1",
        "R$ 1 / US$ 1",
        "R$ + 1",
        "R$ (1+1)",
    ] {
        assert_eq!(calc(text, "pt-BR"), None, "{text}");
    }
}

#[test]
fn no_cent_is_lost() {
    gives(
        "R$ 99.999.999.999.999.999.999.999.999,99 + 0,01",
        "R$ 100.000.000.000.000.000.000.000.000,00",
        "R$ 100,000,000,000,000,000,000,000,000.00",
    );
    gives("10^30+0,01-10^30", "0,01", "0.01");
    gives("10/3*0,0015", "0,01", "0.01");
}

#[test]
fn compound_interest_is_calculated() {
    gives("1000*1,01^180", "5.995,80", "5,995.80");
    gives("R$ 1000*1.0079^120", "R$ 2.570,95", "R$ 2,570.95");
    gives("1000*1,0079^360", "16.993,40", "16,993.40");
    gives("1000*(1+0,7974%)^360", "17.448,53", "17,448.53");
    // The instalment of a loan.
    gives(
        "R$ 300000,00*0,0079*1,0079^360/(1,0079^360-1)",
        "R$ 2.518,19",
        "R$ 2,518.19",
    );
    assert!(calc("2^700", "en").is_some());
}

#[test]
fn a_number_that_reads_one_way_decides_for_the_others() {
    gives("R$ 1.250,00 + R$ 1.250", "R$ 2.500,00", "R$ 2,500.00");
    gives("R$ 1.250 + R$ 1.250,00", "R$ 2.500,00", "R$ 2,500.00");
    gives("R$ 1.250*0,9", "R$ 1.125,00", "R$ 1,125.00");
    gives("1,250*0.9", "1.125,00", "1,125.00");
    gives("1.250+1.000.000", "1.001.250", "1,001,250");
    // No evidence, or one against the other: the language decides.
    gives("1.250*2", "2.500", "2.50");
    gives("1.250*2+0,5-0.5", "2.500,00", "2.50");
    gives("1.250*1\u{a0}000", "1.250.000", "1,250.00");
    let shown = calc("R$ 1.250*0,9", "en").unwrap();
    assert_eq!(shown.text(false), "R$ 1250 × 0.9 = R$ 1,125.00");
}

#[test]
fn a_result_has_the_signs_of_every_language_of_parlo() {
    for (locales, result) in [
        (
            &[
                "pt-BR", "pt-PT", "de", "es", "it", "tr", "id", "jv", "su", "nl",
            ][..],
            "1.250,50",
        ),
        (&["fr", "ru", "uk", "pl", "cs"], "1\u{a0}250,50"),
        (&["en", "zh-Hans", "zh-Hant", "ar", "he"], "1,250.50"),
    ] {
        for locale in locales {
            assert_eq!(calc("1250+0,5", locale).unwrap().result, result, "{locale}");
        }
    }
}

#[test]
fn a_date_is_no_calculation() {
    for text in ["01/02/2027", "10/02/2027", "007+1", "00,5+1"] {
        assert_eq!(calc(text, "pt-BR"), None, "{text}");
    }
    gives("0+0,5", "0,50", "0.50");
}

#[test]
fn money_can_have_its_minus_after_the_currency() {
    both("R$ -5+10", "R$ -5 + 10 = R$ 5,00", "R$ -5 + 10 = R$ 5.00");
    both("10-R$-5", "10 - R$-5 = R$15,00", "10 - R$-5 = R$15.00");
    assert_eq!(calc("R$ --5+1", "en"), None);
}

#[test]
fn a_small_result_is_never_shown_as_zero() {
    gives("0,004*1", "0,004", "0.004");
    gives("1/300", "0,0033", "0.0033");
    gives("-1/300", "-0,0033", "-0.0033");
    gives("R$ 1/3000", "R$ 0,00033", "R$ 0.00033");
    gives("0,00499999*1", "0,005", "0.005");
    gives("0,0099*0,1", "0,00099", "0.00099");
    gives("0,005*1", "0,01", "0.01");
    gives("0,5-0,5", "0,00", "0.00");
    let none = |text| calculate(text, Format::of("en"), 0).unwrap().result;
    assert_eq!(none("1/3"), "0.33");
    assert_eq!(none("1/2"), "1");
    assert_eq!(
        calc("10^-20", "en").unwrap().result,
        "0.00000000000000000001"
    );
}

#[test]
fn a_number_that_reads_two_ways_brings_the_calculation() {
    let pt = calc("1.250*2", "pt-BR").unwrap();
    assert_eq!(pt.text(false), "1250 × 2 = 2.500");
    let en = calc("1.250*2", "en").unwrap();
    assert_eq!(en.text(false), "1.250 × 2 = 2.50");
    let plain = calc("1250*2", "en").unwrap();
    assert_eq!(plain.text(false), "2,500");
    assert_eq!(plain.text(true), "1250 × 2 = 2,500");
}

#[test]
fn the_calculation_is_written_as_it_was_read() {
    both(
        "-( R$1.250,00+5 )*2^-1/4",
        "-(R$1250,00 + 5) × 2^-1 ÷ 4 = -R$156,88",
        "-(R$1250.00 + 5) × 2^-1 ÷ 4 = -R$156.88",
    );
    both("15%OF 800", "15% OF 800 = 120", "15% OF 800 = 120");
    both("1+-2", "1 + -2 = -1", "1 + -2 = -1");
}

#[test]
fn what_is_no_calculation_is_left_alone() {
    for text in [
        "", " ", ")", "D", "P", "/", "-)", "3", "-3", "(3)", "10%", "R$ 5", "= 1+1", "=1+1",
        "> foo", "1+", "*2", "1 2", "1+1=2", "1+1 ok", "1+1.", "1+1\n", "1+1\n2", "(1+1", "1+1)",
        "()", "1+()", "1/0", "1/(2-2)", "0^-1", "2^0,5", "10%%+1", "3 of 4", "10%5", "SUM(1+1)",
        "1e5+1", "2x3", "١+١", "1+1 👍", "of 3", "1 of", "1,+1",
    ] {
        for locale in ["pt-BR", "en", "fr", "zh-Hans", ""] {
            assert_eq!(calc(text, locale), None, "{text:?} in {locale}");
        }
    }
}

#[test]
fn what_is_too_long_deep_or_large_is_left_alone() {
    let deep = |by| format!("{}1+1{}", "(".repeat(by), ")".repeat(by));
    assert!(calc(&deep(30), "en").is_some());
    for text in [
        deep(40),
        "(".repeat(256),
        "-".repeat(200) + "1+1",
        "2^".repeat(100) + "1",
        "1+".repeat(200) + "1",
        format!("{}+1", "9".repeat(41)),
        "9^9^9^9".to_owned(),
        "2^1001".to_owned(),
        "1^99999999999999999999".to_owned(),
        "2^-99999999999999999999".to_owned(),
        "9^900*9^900".to_owned(),
        "10^310".to_owned(),
        "10^-310".to_owned(),
        "99999999^999*99999999^999*99999999^999/99999999^999/99999999^999/99999999^999".to_owned(),
    ] {
        assert_eq!(calc(&text, "en"), None, "{text}");
    }
}

/// The same numbers each time.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[test]
fn any_text_is_answered_soon_and_no_result_opens_a_calculation() {
    const NUMBERS: [&str; 10] = [
        "1",
        "0",
        "12",
        "1250",
        "0,9",
        ".1",
        "1.250",
        "1,250.00",
        "5%",
        "99999999999999999999",
    ];
    const SIGNS: [&str; 7] = ["+", "-", " * ", "/", "^", " of ", "-("];
    const PIECES: [&str; 18] = [
        "(", ")", "%", "-", "5,", "1.25.0", " ", "\u{a0}", "R$", "US$ ", "$", "€", " de ", "=",
        "\n", "a", "é", "👍",
    ];
    const LOCALES: [&str; 4] = ["pt-BR", "en", "fr", "de"];
    let mut random = Random(0x5eed);
    let mut calculated = 0;
    let began = Instant::now();
    for _ in 0..200_000 {
        // A number and a sign in turn, and now and then any piece at all.
        let most = [4, 8, 16, 150][random.below(4)];
        let noise = [2, 10, 100][random.below(3)];
        let text: String = (0..random.below(most))
            .map(|at| match (random.below(noise), at % 2) {
                (0, _) => PIECES[random.below(PIECES.len())],
                (_, 0) => NUMBERS[random.below(NUMBERS.len())],
                _ => SIGNS[random.below(SIGNS.len())],
            })
            .collect();
        let locale = LOCALES[random.below(LOCALES.len())];
        let places = random.below(11) as u32;
        if let Some(done) = calculate(&text, Format::of(locale), places) {
            calculated += 1;
            for both in [false, true] {
                let text = done.text(both);
                assert!(!text.starts_with(['=', '#', ';']), "{text}");
                assert!(!text.contains('\n') && text.trim() == text, "{text}");
            }
        }
    }
    assert!(calculated > 10_000, "only {calculated} were calculations");
    // Far more than they need, also on a slow computer.
    assert!(began.elapsed() < Duration::from_secs(60));
}

#[test]
fn the_longest_calculations_do_not_take_long() {
    let chain = |piece: &str| {
        let times = (MAX_TEXT - 1) / piece.len();
        piece.repeat(times) + "3"
    };
    // Exponents of 0 throw away what was calculated, so each is paid for anew.
    let wasted = "+1^(99999999^999-99999999^999)".repeat(7);
    for text in [
        chain("7/"),
        chain("1/7+"),
        chain("0,123456789/"),
        chain("99999999999999999999/7+"),
        chain("1,0001^97*"),
        chain("1/3^40+"),
        chain("9^999/9^999*"),
        format!("1{wasted}"),
        "99999999^999+1".to_owned(),
        "0*99999999^999+1".to_owned(),
        "1/99999999^37".to_owned(),
        "99999999^999/99999998^999".to_owned(),
    ] {
        let began = Instant::now();
        let _ = calc(&text, "en");
        let took = began.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?} {text}");
    }
}

#[test]
fn sums_and_products_of_cents_match_whole_numbers() {
    let mut random = Random(0xce75);
    let cents = |cents: i128| format!("{}.{:02}", cents / 100, cents % 100);
    for _ in 0..20_000 {
        let one = random.below(usize::MAX >> 4) as i128;
        let two = random.below(1_000_000) as i128;
        let times = random.below(1_000) as i128;
        let text = format!("{} + {} * {times}", cents(one), cents(two));
        let result = calc(&text, "en").unwrap().result.replace(',', "");
        assert_eq!(result, cents(one + two * times), "{text}");
    }
}
