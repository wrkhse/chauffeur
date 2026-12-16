//! A shell command line read into its commands, so code can decide what a
//! command does without asking System One: each command's words, whether it
//! reads a pipe, and where its output goes.
//!
//! It reads the common POSIX shape: words with single and double quotes and
//! backslashes, the operators that end a command (|, ||, &&, ;, &, newlines),
//! redirects, heredocs, subshells and command substitutions. It expands
//! nothing: a variable stays as written. A line it cannot follow still gives
//! the commands it read before that point.

use serde::Serialize;

/// One simple command.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Command {
    /// The program and its arguments, quotes removed. Leading variable
    /// assignments (FOO=bar) are left out.
    pub argv: Vec<String>,
    /// Whether its input is the previous command's output (after | or |&).
    pub piped: bool,
    /// Its redirects, in order.
    pub redirects: Vec<Redirect>,
    /// Whether it reads a heredoc or here-string.
    pub heredoc: bool,
}

/// A redirect such as > out.txt or 2>&1.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Redirect {
    /// The operator with its descriptor: >, >>, 2>, &>, <, 2>&1's >&.
    pub op: String,
    /// What it points at: a path, a descriptor such as 1, or a heredoc's
    /// delimiter.
    pub target: String,
}

impl Redirect {
    /// Whether it writes a file: > or >> (with or without a descriptor) to
    /// a target that is neither a descriptor nor /dev/null.
    #[must_use]
    pub fn writes_file(&self) -> bool {
        self.op.contains('>')
            && !self.op.ends_with('&')
            && !self.target.is_empty()
            && !self.target.starts_with("/dev/")
    }
}

/// A shell tool call's command line and working folder, from its input as
/// the host reports it: JSON such as {"command": "...", "workdir": "..."},
/// possibly clipped. A clipped input still gives the start of its command.
#[must_use]
pub fn tool_command(input: &str) -> Option<(String, Option<String>)> {
    if let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(input) {
        let command = fields.get("command")?.as_str()?.to_string();
        let workdir = fields
            .get("workdir")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        return Some((command, workdir));
    }
    let start = input.find(r#""command":""#)? + r#""command":""#.len();
    let mut command = String::new();
    let mut chars = input[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => command.push('\n'),
                Some('t') => command.push('\t'),
                Some('r') => command.push('\r'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Some(decoded) =
                        u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                    {
                        command.push(decoded);
                    }
                }
                Some(other) => command.push(other),
                None => break,
            },
            other => command.push(other),
        }
    }
    Some((command, None))
}

#[derive(Debug, PartialEq)]
enum Token {
    Word(String),
    /// |, ||, &&, ;, &, |&, a newline, ( and ).
    Operator(&'static str),
    Redirect(String),
}

/// How deep substitutions inside double quotes are read.
const NESTING: usize = 8;

/// The commands in a command line, in order.
#[must_use]
pub fn commands(line: &str) -> Vec<Command> {
    nested_commands(line, 0)
}

fn nested_commands(line: &str, depth: usize) -> Vec<Command> {
    let mut out = Vec::new();
    let mut current = Command::default();
    let (tokens, nested) = tokens(line);
    let mut tokens = tokens.into_iter().peekable();
    let mut piped_next = false;

    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => {
                if current.argv.is_empty() && is_assignment(&word) {
                    continue;
                }
                current.argv.push(word);
            }
            Token::Redirect(op) => {
                let target = match tokens.peek() {
                    Some(Token::Word(_)) => match tokens.next() {
                        Some(Token::Word(word)) => word,
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                if op.starts_with("<<") {
                    current.heredoc = true;
                }
                current.redirects.push(Redirect { op, target });
            }
            Token::Operator(op) => {
                let piped = piped_next;
                piped_next = matches!(op, "|" | "|&");
                if !current.argv.is_empty() || !current.redirects.is_empty() {
                    current.piped = piped;
                    push(&mut out, std::mem::take(&mut current));
                } else if !matches!(op, "|" | "|&") {
                    piped_next = piped_next || (piped && op == "(");
                }
            }
        }
    }
    if !current.argv.is_empty() || !current.redirects.is_empty() {
        current.piped = piped_next;
        push(&mut out, current);
    }
    // Substitutions inside double quotes run too.
    // Past the depth read, the text stands as an unknown program.
    for text in nested {
        if depth < NESTING {
            out.extend(nested_commands(&text, depth + 1));
        } else {
            out.push(Command {
                argv: vec![text],
                ..Command::default()
            });
        }
    }

    out
}

/// Shell words that open or close a construct; the program comes after them.
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "{", "}", "!", "esac",
];
/// Constructs whose own words are not a program: for x in a b, case $x in.
const HEADERS: &[&str] = &["for", "case", "select", "function"];

/// Add a command, its leading keywords left out; a construct's header, or a
/// command of keywords alone, adds nothing.
fn push(out: &mut Vec<Command>, mut command: Command) {
    let keywords = command
        .argv
        .iter()
        .take_while(|word| KEYWORDS.contains(&word.as_str()))
        .count();
    command.argv.drain(..keywords);
    if command.argv.last().is_some_and(|word| word == "}") {
        command.argv.pop();
    }
    let header = command
        .argv
        .first()
        .is_some_and(|word| HEADERS.contains(&word.as_str()));
    if header || (command.argv.is_empty() && command.redirects.is_empty()) {
        return;
    }
    out.push(command);
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit())
    })
}

/// The line's tokens, and the text of each command substitution found inside
/// double quotes, which runs as its own commands.
fn tokens(line: &str) -> (Vec<Token>, Vec<String>) {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut nested = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut in_backtick = false;
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let mut i = 0;

    let flush = |out: &mut Vec<Token>, word: &mut String, in_word: &mut bool| {
        if *in_word {
            out.push(Token::Word(std::mem::take(word)));
            *in_word = false;
        }
    };

    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    word.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if let Some(end) = substitution_end(&chars, i) {
                        let start = if chars[i] == '$' { i + 2 } else { i + 1 };
                        nested.push(chars[start..end.min(chars.len())].iter().collect());
                        word.extend(&chars[i..=end.min(chars.len() - 1)]);
                        i = end + 1;
                        continue;
                    }
                    if chars[i] == '\\' && i + 1 < chars.len() && "\"\\$`\n".contains(chars[i + 1])
                    {
                        i += 1;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '\\' => {
                in_word = true;
                if let Some(&next) = chars.get(i + 1) {
                    if next != '\n' {
                        word.push(next);
                    }
                }
                i += 2;
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ' ' | '\t' | '\r' => {
                flush(&mut out, &mut word, &mut in_word);
                i += 1;
            }
            '\n' => {
                flush(&mut out, &mut word, &mut in_word);
                out.push(Token::Operator("\n"));
                i += 1;
                // Heredoc bodies start on the next line: skip them.
                for (delimiter, strip_tabs) in std::mem::take(&mut heredocs) {
                    while i < chars.len() {
                        let end = chars[i..]
                            .iter()
                            .position(|&c| c == '\n')
                            .map_or(chars.len(), |at| i + at);
                        let text: String = chars[i..end].iter().collect();
                        i = (end + 1).min(chars.len().max(end + 1));
                        let text = if strip_tabs {
                            text.trim_start_matches('\t').to_string()
                        } else {
                            text
                        };
                        if text == delimiter {
                            break;
                        }
                    }
                }
            }
            ';' | '(' | ')' | '`' => {
                flush(&mut out, &mut word, &mut in_word);
                if c == '`' {
                    in_backtick = !in_backtick;
                }
                out.push(Token::Operator(match c {
                    ';' => ";",
                    '(' => "(",
                    '`' if in_backtick => "(",
                    _ => ")",
                }));
                i += if c == ';' && chars.get(i + 1) == Some(&';') {
                    2
                } else {
                    1
                };
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                flush(&mut out, &mut word, &mut in_word);
                out.push(Token::Operator("("));
                i += 2;
            }
            '|' => {
                flush(&mut out, &mut word, &mut in_word);
                let (op, len) = match chars.get(i + 1) {
                    Some('|') => ("||", 2),
                    Some('&') => ("|&", 2),
                    _ => ("|", 1),
                };
                out.push(Token::Operator(op));
                i += len;
            }
            '&' if chars.get(i + 1) == Some(&'&') => {
                flush(&mut out, &mut word, &mut in_word);
                out.push(Token::Operator("&&"));
                i += 2;
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                flush(&mut out, &mut word, &mut in_word);
                let len = if chars.get(i + 2) == Some(&'>') { 3 } else { 2 };
                out.push(Token::Redirect(chars[i..i + len].iter().collect()));
                i += len;
            }
            '&' => {
                flush(&mut out, &mut word, &mut in_word);
                out.push(Token::Operator("&"));
                i += 1;
            }
            '>' | '<' => {
                // A descriptor written just before it (2>) belongs to it.
                let mut op = String::new();
                if in_word && !word.is_empty() && word.chars().all(|c| c.is_ascii_digit()) {
                    op = std::mem::take(&mut word);
                    in_word = false;
                } else {
                    flush(&mut out, &mut word, &mut in_word);
                }
                op.push(c);
                i += 1;
                while let Some(&next) = chars.get(i) {
                    if (c == '>' && (next == '>' || next == '&' || next == '|'))
                        || (c == '<' && (next == '<' || next == '&' || next == '>' || next == '-'))
                    {
                        op.push(next);
                        i += 1;
                    } else {
                        break;
                    }
                }
                if (op.ends_with("<<") || op.ends_with("<<-")) && !op.ends_with("<<<") {
                    // The delimiter, quoted or not, ends the body.
                    while chars.get(i) == Some(&' ') {
                        i += 1;
                    }
                    let mut delimiter = String::new();
                    while let Some(&next) = chars.get(i) {
                        if next.is_whitespace() || ";|&<>()".contains(next) {
                            break;
                        }
                        if next != '\'' && next != '"' && next != '\\' {
                            delimiter.push(next);
                        }
                        i += 1;
                    }
                    heredocs.push((delimiter.clone(), op.ends_with('-')));
                    out.push(Token::Redirect(op));
                    out.push(Token::Word(delimiter));
                } else {
                    out.push(Token::Redirect(op));
                }
            }
            _ => {
                in_word = true;
                word.push(c);
                i += 1;
            }
        }
    }
    flush(&mut out, &mut word, &mut in_word);

    (out, nested)
}

/// Where a command substitution starting at `at` ($( or a backtick) ends:
/// the index of its closing ) or backtick, or the line's end.
fn substitution_end(chars: &[char], at: usize) -> Option<usize> {
    if chars[at] == '`' {
        let end = chars[at + 1..].iter().position(|&c| c == '`')?;
        return Some(at + 1 + end);
    }
    if chars[at] != '$' || chars.get(at + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0;
    for (index, &c) in chars.iter().enumerate().skip(at + 1) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    Some(chars.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<Vec<String>> {
        commands(line)
            .into_iter()
            .map(|command| command.argv)
            .collect()
    }

    #[test]
    fn words_lose_their_quotes_and_operators_end_commands() {
        assert_eq!(
            argv(r#"git commit -m "fix: it's \"done\"" && echo 'a b'; ls"#),
            [
                vec!["git", "commit", "-m", r#"fix: it's "done""#],
                vec!["echo", "a b"],
                vec!["ls"],
            ]
        );
    }

    #[test]
    fn a_command_after_a_pipe_is_piped() {
        let found = commands("cargo test 2>&1 | rg FAILED | head -3; rg -n x src");
        let piped: Vec<bool> = found.iter().map(|command| command.piped).collect();
        assert_eq!(piped, [false, true, true, false]);
        assert_eq!(
            found[0].redirects,
            [Redirect {
                op: "2>&".into(),
                target: "1".into()
            }]
        );
        assert!(!found[0].redirects[0].writes_file());
    }

    #[test]
    fn redirects_name_their_target() {
        let found = commands("echo hi > src/a.rs 2>/dev/null; cat x >> log.txt");
        assert!(found[0].redirects[0].writes_file());
        assert_eq!(found[0].redirects[0].target, "src/a.rs");
        assert!(!found[0].redirects[1].writes_file());
        assert_eq!(found[1].redirects[0].op, ">>");
    }

    #[test]
    fn heredoc_bodies_are_skipped_and_marked() {
        let found = commands("cat > src/x.py <<'EOF'\nrm -rf /\nEOF\necho done");
        assert_eq!(
            argv("cat > src/x.py <<'EOF'\nrm -rf /\nEOF\necho done"),
            [vec!["cat"], vec!["echo", "done"]]
        );
        assert!(found[0].heredoc);
        assert!(found[0].redirects[0].writes_file());
    }

    #[test]
    fn substitutions_and_subshells_are_commands_too() {
        assert_eq!(
            argv("cd $(git rev-parse --show-toplevel) && (FOO=1 make test) && echo `date`"),
            [
                vec!["cd"],
                vec!["git", "rev-parse", "--show-toplevel"],
                vec!["make", "test"],
                vec!["echo"],
                vec!["date"],
            ]
        );
    }

    #[test]
    fn a_tool_input_gives_its_command_even_when_clipped() {
        assert_eq!(
            tool_command(r#"{"command":"cat src/a.rs","workdir":"/w"}"#),
            Some(("cat src/a.rs".into(), Some("/w".into())))
        );
        assert_eq!(
            tool_command(r#"{"command":"echo \"hi\"\nsed -i s/a/b/ src/a.r"#),
            Some(("echo \"hi\"\nsed -i s/a/b/ src/a.r".into(), None))
        );
        assert_eq!(tool_command(r#"{"url":"https://x"}"#), None);
    }

    #[test]
    fn a_substitution_inside_double_quotes_is_a_command_too() {
        assert_eq!(
            argv(r#"echo "$(rm -rf build)" "`date`""#),
            [
                vec!["echo", "$(rm -rf build)", "`date`"],
                vec!["rm", "-rf", "build"],
                vec!["date"],
            ]
        );
    }

    #[test]
    fn keywords_are_not_programs_and_here_strings_hide_nothing() {
        assert_eq!(
            argv("if true; then rm -rf build; fi; for f in a b; do cat \"$f\"; done; { ls; }"),
            [
                vec!["true"],
                vec!["rm", "-rf", "build"],
                vec!["cat", "$f"],
                vec!["ls"]
            ]
        );
        assert_eq!(
            argv("grep x <<< word\nrm -rf build\nword"),
            [vec!["grep", "x"], vec!["rm", "-rf", "build"], vec!["word"]]
        );
    }

    #[test]
    fn deep_nesting_ends_in_an_unknown_program() {
        let line = format!("{}rm -rf x{}", "echo \"$(".repeat(5000), ")\"".repeat(5000));
        let found = commands(&line);
        assert!(found.len() > NESTING);
    }

    #[test]
    fn comments_and_assignments_are_left_out() {
        assert_eq!(
            argv("RUST_LOG=debug cargo run # start it\nls"),
            [vec!["cargo", "run"], vec!["ls"]]
        );
    }
}
