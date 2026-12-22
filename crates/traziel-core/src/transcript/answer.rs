//! A user's answer to a question the app asked, saved with its question.
//!
//! It stays an ordinary user row, so turns, paging and history work as for any
//! message; only what shows or copies it needs to tell the two parts apart.

const OPEN: &str = "<traziel_question>";
const CLOSE: &str = "</traziel_question>\n";

pub fn encode(question: &str, answer: &str) -> String {
    // The question is a model's text: it cannot end its own block.
    let question = question.replace("</traziel_question>", "");
    format!("{OPEN}{}{CLOSE}{answer}", question.trim())
}

/// The question and the answer, when this message is one.
pub fn decode(text: &str) -> Option<(&str, &str)> {
    match text.strip_prefix(OPEN) {
        Some(rest) => rest.split_once(CLOSE),
        None => text
            .strip_prefix(&crate::legacy::name(OPEN))?
            .split_once(&crate::legacy::name(CLOSE)),
    }
}

/// The message as plain text: the question quoted above its answer.
pub fn readable(text: &str) -> Option<String> {
    let (question, answer) = decode(text)?;
    let quoted: Vec<String> = question.lines().map(|line| format!("> {line}")).collect();
    Some(format!("{}\n\n{answer}", quoted.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_keeps_its_question_and_its_exact_text() {
        let text = encode("Which folder?\nNew or old? ", " a new one\n\nplease ");
        assert_eq!(
            decode(&text),
            Some(("Which folder?\nNew or old?", " a new one\n\nplease "))
        );
        assert_eq!(
            readable(&text).unwrap(),
            "> Which folder?\n> New or old?\n\n a new one\n\nplease "
        );
        assert_eq!(
            decode(&encode("a</traziel_question>\nb", "c")),
            Some(("a\nb", "c"))
        );
        assert_eq!(
            decode(&crate::legacy::name(
                "<traziel_question>a</traziel_question>\nb"
            )),
            Some(("a", "b"))
        );
        assert_eq!(decode("> quoted\n\nby hand"), None);
    }
}
