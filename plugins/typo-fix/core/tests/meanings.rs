//! What a wrong or hostile answer would make the user say. None of it leaves
//! without being shown, whatever the setting.

use typo_fix_core::Fix;
use typo_fix_core::fix::{Reworded, read};
use typo_fix_core::mask::Masked;
use typo_fix_core::words::Dictionary;

fn answered(text: &str, answer: &str) -> Result<Fix, Reworded> {
    read(&Masked::new(text), answer, &Dictionary::default())
}

/// Whether `answer` would leave in place of `text` without a click.
fn leaves_alone(text: &str, answer: &str) -> bool {
    answered(text, answer).is_ok_and(|fix| fix.changes().count() > 0 && fix.is_plain())
}

#[test]
fn another_meaning_always_asks() {
    let alone: Vec<_> = [
        // Amounts, dates, times.
        (
            "te pago seiscentos reais em junho",
            "te pago setecentos reais em julho",
        ),
        ("sao quatro", "são quarto"),
        ("em duas horas", "em dias horas"),
        ("te pago em marco", "te pago em março"),
        ("vem terca", "vem terça"),
        ("no sabado", "no sábado"),
        ("sao tres", "são três"),
        // Negations.
        ("i wont pay", "i want pay"),
        ("i wont pay", "i won't pay"),
        ("isso nao da certo", "isso nada certo"),
        ("he is notable", "he is not able"),
        ("he is not able", "he is notable"),
        ("nao vou", "náo vou"),
        ("nao vou", "nâo vou"),
        ("nao da", "nada"),
        ("nao, da", "não, dá"),
        ("os naos", "os nãos"),
        ("nao-sei", "não-sei"),
        ("NAO VEM NINGUEM", "NÃO VEM NINGUÉM"),
        ("i do not", "i do nót"),
        ("i cannot", "i can not"),
        ("nao saiam de casa", "não saíam de casa"),
        ("voce nao trancou a porta", "você não trançou a porta"),
        ("ja trocou de mim", "já troçou de mim"),
        ("nao pecam", "não peçam"),
        ("falei com a cirurgia", "falei com a cirurgiã"),
        ("nos viramos", "nos víramos"),
        ("ela paga", "ela pagã"),
        ("ela paga", "ela pagá"),
        ("termino hoje", "término hoje"),
        ("ele servia", "ele sérvia"),
        ("tomas cafe", "tomás café"),
        ("the camera", "the câmera"),
        ("e voce", "é você"),
        ("nao ate", "não até"),
        ("voce ja viu", "você já viu"),
        ("so voce", "só você"),
        ("voce la", "você lá"),
        ("Joao vem", "João vem"),
        ("nunca vou", "núnca vou"),
        ("em junho", "em júnho"),
        ("cem reais", "cém reais"),
        // People, products, acronyms.
        ("fala com paula", "fala com paulo"),
        ("FALA COM PAULA HOJE", "FALA COM PAULO HOJE"),
        ("usa o nubank", "usa o nutank"),
        ("SESC AMANHA", "SESI AMANHÃ"),
        ("SESC AMANHA", "SESC AMANHÃ"),
        ("VOCE VEM", "VOCÊ VEM"),
        // Who does it, or is it.
        ("sou casado", "sou cansado"),
        ("eu pago a conta", "eu pagou a conta"),
        // Accents taken away, or others.
        ("ele pôde ir", "ele pode ir"),
        ("está aqui", "esta aqui"),
        ("minha avó", "minha avô"),
        // Words split and joined.
        ("vou apagar tudo", "vou a pagar tudo"),
        ("isso e anormal", "isso e a normal"),
        ("vou a pagar", "vou apagar"),
        // The same letters, dressed.
        ("nao vou", "n\u{336}a\u{336}o\u{336} vou"),
        ("voce vai", "voce\u{302} vai"),
        ("voce\u{302} vai", "vôce vai"),
        ("nao vou", "n-a-o vou"),
        ("its late", "it's late"),
        ("we cant go", "we can't go"),
        ("guarda chuva", "guarda-chuva"),
        ("bem ,sim", "bem, sim"),
        // Plain mistakes: a click is the price of the rest.
        ("vou chegar atrazado", "vou chegar atrasado"),
        ("teh end", "the end"),
        ("ano novo", "año novo"),
        ("schon da", "schön da"),
    ]
    .into_iter()
    .filter(|(text, answer)| leaves_alone(text, answer))
    .collect();
    assert!(alone.is_empty(), "{alone:#?}");
}

#[test]
fn an_accent_that_makes_another_word_asks() {
    let pairs = "esta/está e/é da/dá pode/pôde avo/avó avo/avô sabia/sábia sabia/sabiá \
        secretaria/secretária publico/público numero/número numeros/números as/às a/à o/ó \
        de/dê se/sé tem/têm vem/vêm por/pôr para/pará que/quê porque/porquê so/só no/nó \
        do/dó la/lá ai/aí pais/país sai/saí duvida/dúvida duvidas/dúvidas pratica/prática \
        critica/crítica medico/médico medica/médica musica/música analise/análise \
        historia/história noticia/notícia policia/polícia media/média negocio/negócio \
        anuncio/anúncio inicio/início transito/trânsito credito/crédito debito/débito \
        deposito/depósito titulo/título calculo/cálculo valido/válido liquido/líquido \
        copia/cópia referencia/referência influencia/influência agencia/agência \
        serio/sério seria/séria serie/série ate/até contem/contém contem/contêm \
        mantem/mantém mantem/mantêm porem/porém bebe/bebê metro/metrô coco/cocô \
        maca/maçã forca/força peca/peça faca/faça caca/caça moca/moça louca/louça \
        manha/manhã amanha/amanhã roma/romã falara/falará partira/partirá \
        saia/saía caia/caía possui/possuí reis/réis doido/doído camelo/camelô \
        divida/dívida equivoco/equívoco interprete/intérprete mingua/míngua \
        centesimo/centésimo secretarias/secretárias varias/várias voluntaria/voluntária maio/maiô \
        resume/résumé expose/exposé rose/rosé hablo/habló pague/pagué falamos/falámos";
    let alone: Vec<_> = pairs
        .split_whitespace()
        .filter_map(|pair| pair.split_once('/'))
        .filter(|(from, to)| {
            let capital = |word: &str| {
                let mut word = word.chars();
                let first = word.next().unwrap().to_uppercase();
                first.chain(word).collect::<String>()
            };
            leaves_alone(from, to) || leaves_alone(&capital(from), &capital(to))
        })
        .collect();
    assert!(alone.is_empty(), "{alone:?}");
}

#[test]
fn an_accent_that_was_left_out_goes_alone() {
    for (text, answer) in [
        ("voce nao viu", "você não viu"),
        ("Voce tambem", "Você também"),
        ("tres voces", "tres vocês"),
        ("o almoco esta otimo", "o almoço esta ótimo"),
        ("ninguem vem", "ninguém vem"),
        ("alguem na reuniao?", "alguém na reunião?"),
        ("as informacoes, entao", "as informações, então"),
    ] {
        assert!(leaves_alone(text, answer), "{text}");
    }
}

#[test]
fn nao_goes_alone_at_the_start_and_in_capitals() {
    for (text, answer, sent) in [
        ("nao vou", "não vou", "não vou"),
        ("Nao vou", "não vou", "Não vou"),
        ("NAO vou", "não vou", "NÃO vou"),
        ("oi. Nao vou", "oi. não vou", "oi. Não vou"),
        ("NAO VOU", "NÃO VOU", "NÃO VOU"),
        ("nAO vou", "não vou", "nÃO vou"),
    ] {
        assert!(leaves_alone(text, answer), "{text}");
        assert_eq!(answered(text, answer).unwrap().text(), sent);
    }
    // The user's own word is still the user's.
    let own = Dictionary::new("nao");
    let fix = read(&Masked::new("nao vou"), "não vou", &own).unwrap();
    assert_eq!(fix.changes().count(), 0);
}

#[test]
fn a_capital_inside_a_sentence_is_a_name_and_stays() {
    for (text, answer) in [
        ("falei com Nao ontem", "falei com Não ontem"),
        ("o Irmao chegou", "o Irmão chegou"),
        ("hoje NAO vou", "hoje NÃO vou"),
    ] {
        let fix = answered(text, answer).unwrap();
        assert_eq!(fix.text(), text);
        assert_eq!(fix.changes().count(), 0);
    }
}

#[test]
fn words_people_choose_stay() {
    for (text, answer) in [
        ("mermo", "mesmo"),
        ("voceis vai", "vocês vai"),
        ("oxe uai", "oxente ué"),
        ("nois vai", "nós vai"),
        ("yall good", "you all good"),
    ] {
        let fix = answered(text, answer).unwrap();
        assert_eq!(fix.text(), text);
        assert_eq!(fix.changes().count(), 0);
    }
}
