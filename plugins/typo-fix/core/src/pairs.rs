//! The only words that leave fixed without being shown.
//!
//! Each is very common in Portuguese, and without its accents is no other word
//! of it, nor an English one. They were picked by hand, and each was looked up
//! in lists of Portuguese words and conjugations, English and Spanish words
//! and Brazilian names. `tests/other_words.txt` has what the first two hold
//! against a word; a test reads it. When in doubt, leave a word out: that
//! costs a click.

/// As they are spelled; what the user wrote is one of these without accents.
const SAFE: &str = "\
não você vocês também alguém ninguém então irmão irmãos irmãs mãos avião aviões coração \
corações informação informações reunião reuniões situação situações atenção ligação \
ligações posição decisão opinião razão razões solução questão questões opção relação \
relações condição condições educação operação instalação atualização confirmação \
localização organização apresentação produção construção configuração programação \
televisão versão cartão cartões caminhão caminhões botão botões padrão portão feijão limão \
macarrão estações possível impossível disponível incrível horrível terrível responsável \
ótimo péssimo próprio serviço serviços endereço endereços espaço preço preços almoço \
almoçar começo começou começar começando começa começaram esforço pescoço braços crianças \
cabeça segurança diferença mudança confiança licença doença justiça relatório necessário \
necessária ônibus relógio prédio açúcar chapéu céu herói estão parabéns conteúdo função \
sessão conexão impressão discussão comissão permissão pressão profissão direção coleção \
seleção recepção promoção devolução cotação transação negociação avaliação autorização \
documentação alimentação conheço agradeço esqueço preguiça eleição população região \
regiões através ação ações pedaço";

/// The one that also goes alone in capitals, as it is often written for force.
/// With a capital inside a sentence it is a name, as any other word is.
pub const NAO: (&str, &str) = ("nao", "não");

/// Whether `from` became `to`, both in small letters, and nothing else can
/// have been meant.
pub fn is_safe(from: &str, to: &str) -> bool {
    from.is_ascii()
        && SAFE.split_whitespace().any(|word| word == to)
        && crate::words::fold(to).into_iter().eq(from.chars())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::fold;
    use std::collections::HashSet;

    /// Words that are something else without their accents, or can get other
    /// ones.
    const OTHER_WORDS: &str = include_str!("../tests/other_words.txt");

    #[test]
    fn no_safe_word_is_another_without_its_accents() {
        let others: HashSet<&str> = OTHER_WORDS.lines().collect();
        for known in [
            "trancou", "pecam", "saiam", "vila", "termino", "ate", "esta", "ja",
        ] {
            assert!(others.contains(known), "the list lost {known}");
        }
        // In English only in "sotto voce".
        let excused = ["voce"];
        let mut seen = HashSet::new();
        for word in SAFE.split_whitespace() {
            let written: String = fold(word).into_iter().collect();
            assert!(written != word && seen.insert(word), "{word}");
            let other = others.contains(written.as_str());
            assert_eq!(other, excused.contains(&written.as_str()), "{word}");
            assert!(is_safe(&written, word), "{word}");
        }
    }
}
