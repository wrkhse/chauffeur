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
    /// Whether it writes a file: > or >> (with or without a descriptor, and
    /// >& or &> to a path) to a target that is neither a descriptor (2>&1,
    /// >&2, >&-) nor a harmless device. A disk such as /dev/sda is a file.
    #[must_use]
    pub fn writes_file(&self) -> bool {
        let descriptor = self.target == "-" || self.target.chars().all(|c| c.is_ascii_digit());

        let duplicates = self.op.ends_with('&') && descriptor;

        self.op.contains('>')
            && !duplicates
            && !self.target.is_empty()
            && !harmless_device(&self.target)
    }

    /// Whether it replaces a file's content: it writes one and does not
    /// append. Appending to a device (/dev/sda) destroys as much, so it counts.
    #[must_use]
    pub fn overwrites(&self) -> bool {
        self.writes_file() && (!self.op.ends_with(">>") || self.target.starts_with("/dev/"))
    }
}

/// Whether a path is a device that takes output with no lasting effect: the
/// null device, the standard streams and the terminal.
#[must_use]
pub fn harmless_device(target: &str) -> bool {
    matches!(
        target,
        "/dev/null" | "/dev/stdout" | "/dev/stderr" | "/dev/tty"
    ) || target
        .strip_prefix("/dev/fd/")
        .is_some_and(|fd| !fd.is_empty() && fd.chars().all(|c| c.is_ascii_digit()))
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
    let mut heredocs: Vec<Heredoc> = Vec::new();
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
                // Heredoc bodies start on the next line: skip them. A body whose
                // delimiter is unquoted still runs its substitutions.
                for heredoc in std::mem::take(&mut heredocs) {
                    let (next, body) = skip_heredoc(&chars, i, &heredoc);
                    i = next;
                    if !heredoc.quoted {
                        substitutions(&body, &mut nested);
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
                    let (delimiter, quoted, next) = heredoc_delimiter(&chars, i);
                    i = next;
                    heredocs.push(Heredoc {
                        delimiter: delimiter.clone(),
                        strip_tabs: op.ends_with('-'),
                        quoted,
                    });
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

/// A heredoc whose body starts on the next line.
#[derive(Clone)]
struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    /// Whether the delimiter was quoted or escaped, which leaves the body
    /// unexpanded.
    quoted: bool,
}

/// The delimiter that ends a heredoc, read from `at` after its << or <<-,
/// whether it was quoted or escaped, and where it ends. Spaces before it are
/// skipped.
fn heredoc_delimiter(chars: &[char], mut at: usize) -> (String, bool, usize) {
    while chars.get(at) == Some(&' ') {
        at += 1;
    }
    let mut delimiter = String::new();
    let mut quoted = false;

    while let Some(&next) = chars.get(at) {
        if next.is_whitespace() || ";|&<>()".contains(next) {
            break;
        }
        if matches!(next, '\'' | '"' | '\\') {
            quoted = true;
        } else {
            delimiter.push(next);
        }
        at += 1;
    }

    (delimiter, quoted, at)
}

/// Where a heredoc's body, starting at `at`, ends: the index after its
/// terminator line, or past the end when there is none, and the body's text.
fn skip_heredoc(chars: &[char], mut at: usize, heredoc: &Heredoc) -> (usize, Vec<char>) {
    let mut body = Vec::new();

    while at < chars.len() {
        let end = chars[at..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(chars.len(), |found| at + found);
        let text: String = chars[at..end].iter().collect();
        at = end + 1;
        let text = if heredoc.strip_tabs {
            text.trim_start_matches('\t')
        } else {
            &text
        };
        if text == heredoc.delimiter {
            break;
        }
        body.extend(text.chars());
        body.push('\n');
    }

    (at, body)
}

/// The text of each command substitution in an expanded body, such as an
/// unquoted heredoc's. A backslash keeps the character after it literal.
fn substitutions(chars: &[char], nested: &mut Vec<String>) {
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        if let Some(end) = substitution_end(chars, i) {
            let start = if chars[i] == '$' { i + 2 } else { i + 1 };
            nested.push(chars[start..end].iter().collect());
            i = end + 1;
            continue;
        }
        i += 1;
    }
}

/// Where a command substitution starting at `at` ($( or a backtick) ends:
/// the index of its closing ) or backtick, or the line's end. Parentheses in
/// quotes, after a backslash or inside a nested substitution do not close it.
fn substitution_end(chars: &[char], at: usize) -> Option<usize> {
    if chars[at] == '`' {
        let end = chars[at + 1..].iter().position(|&c| c == '`')?;
        return Some(at + 1 + end);
    }
    if chars[at] != '$' || chars.get(at + 1) != Some(&'(') {
        return None;
    }
    // What is open, innermost last: each entry is the character that closes
    // it, ) for a group and " for a double-quoted string.
    let mut closers = vec![')'];
    let mut index = at + 2;
    // Heredocs opened on the current line, whose bodies start at its end.
    let mut pending: Vec<Heredoc> = Vec::new();

    while let Some(&closer) = closers.last() {
        let Some(&c) = chars.get(index) else {
            break;
        };
        index += 1;
        if c == '\\' {
            index += 1;
        } else if c == closer {
            closers.pop();
            if closers.is_empty() {
                return Some(index - 1);
            }
        } else if c == '$' && chars.get(index) == Some(&'(') {
            closers.push(')');
            index += 1;
        } else if c == '`' {
            if let Some(end) = chars[index..].iter().position(|&c| c == '`') {
                index += end + 1;
            }
        } else if closer == ')' {
            match c {
                '\'' => {
                    let end = chars[index..].iter().position(|&c| c == '\'');
                    index = end.map_or(chars.len(), |end| index + end + 1);
                }
                '"' => closers.push('"'),
                '(' => closers.push(')'),
                // A here-string (<<<) has no body; a heredoc's body is text,
                // whose quotes and parentheses do not count.
                '<' if chars[index..].starts_with(&['<', '<']) => index += 2,
                '<' if chars.get(index) == Some(&'<') => {
                    let strip_tabs = chars.get(index + 1) == Some(&'-');
                    let (delimiter, quoted, next) =
                        heredoc_delimiter(chars, index + 1 + usize::from(strip_tabs));
                    index = next;
                    pending.push(Heredoc {
                        delimiter,
                        strip_tabs,
                        quoted,
                    });
                }
                '\n' => {
                    for heredoc in std::mem::take(&mut pending) {
                        index = skip_heredoc(chars, index, &heredoc).0;
                    }
                }
                _ => {}
            }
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
    fn a_substitution_ends_at_its_own_closing_parenthesis() {
        for line in [
            r#"echo "$(echo ')'; rm -rf x)""#,
            r#"echo "$(echo "a)b"; rm -rf x)""#,
            r#"echo "$(echo \) ; rm -rf x)""#,
            r#"echo "$(echo "$(echo ')')"; rm -rf x)""#,
            r#"echo "$(echo "\")"; rm -rf x)""#,
            r#"echo "$(echo "`echo )`"; rm -rf x)""#,
            r#"echo "$(echo $(echo ')'); rm -rf x)""#,
            r#"echo "$(echo `echo )`; rm -rf x)""#,
            r#"echo "$(echo `; rm -rf x)""#,
            r#"echo "$(echo ((a)); rm -rf x)""#,
            r#"echo "$(echo 'it''s'; rm -rf x)""#,
        ] {
            assert!(
                argv(line)
                    .iter()
                    .any(|command| command == &["rm", "-rf", "x"]),
                "{line}: {:?}",
                argv(line)
            );
        }
        assert_eq!(
            argv(r#"echo "$((1 + 2))" "$(date)""#),
            [
                vec!["echo", "$((1 + 2))", "$(date)"],
                vec!["1", "+", "2"],
                vec!["date"],
            ]
        );
    }

    #[test]
    fn a_heredoc_inside_a_substitution_keeps_its_quotes_out_of_the_shell() {
        let line = "git commit -m \"$(cat <<'EOF'\nfix: don't crash\nEOF\n)\" && git push --force";
        assert_eq!(
            argv(line),
            [
                vec![
                    "git",
                    "commit",
                    "-m",
                    "$(cat <<'EOF'\nfix: don't crash\nEOF\n)"
                ],
                vec!["git", "push", "--force"],
                vec!["cat"],
            ]
        );

        // A quoted delimiter leaves a substitution in the body unread; an
        // unquoted one reads it, and quotes in either body are plain text.
        let quoted = "echo \"$(cat <<'EOF'\ndon't \"$(rm -rf x)\nEOF\n)\" && ls";
        assert_eq!(
            argv(quoted),
            [
                vec!["echo", "$(cat <<'EOF'\ndon't \"$(rm -rf x)\nEOF\n)"],
                vec!["ls"],
                vec!["cat"],
            ]
        );
        let unquoted = "echo \"$(cat <<EOF\ndon't \"$(rm -rf x) it's\nEOF\n)\" && ls";
        assert_eq!(
            argv(unquoted),
            [
                vec!["echo", "$(cat <<EOF\ndon't \"$(rm -rf x) it's\nEOF\n)"],
                vec!["ls"],
                vec!["cat"],
                vec!["rm", "-rf", "x"],
            ]
        );
    }

    #[test]
    fn heredoc_forms_inside_a_substitution_end_where_the_shell_ends_them() {
        for line in [
            "echo \"$(cat <<-EOF\n\tit's )\n\tEOF\n)\" && rm -rf x",
            "echo \"$(cat <<A <<'B'\nit's\nA\nun'closed )\nB\n)\" && rm -rf x",
            "echo \"$(cat <<   'EOF'\nit's )\nEOF\n)\" && rm -rf x",
            "echo \"$(cat <<\"EOF\"\nit's )\nEOF\n)\" && rm -rf x",
            "echo \"$(cat <<EOF\nnaïve 日本語 don't )\nEOF\n)\" && rm -rf x",
            "echo \"$(cat <<< 'it)'; true)\" && rm -rf x",
            "echo \"$(cat <<< \"it's\" <<EOF\nit's )\nEOF\n)\" && rm -rf x",
        ] {
            assert!(
                argv(line)
                    .iter()
                    .any(|command| command == &["rm", "-rf", "x"]),
                "{line}: {:?}",
                argv(line)
            );
            assert_eq!(argv(line)[1], ["rm", "-rf", "x"], "{line}");
        }
    }

    #[test]
    fn an_unterminated_heredoc_inside_a_substitution_ends_with_the_line() {
        for line in [
            "echo \"$(cat <<EOF\ndon't",
            "echo \"$(cat <<'EOF'\nnaïve 日本語\n",
            "echo \"$(cat <<EOF",
            "echo \"$(cat <<",
            "echo \"$(cat <<-",
            "echo \"$(cat <<<",
            "echo \"$(cat <<EOF\nEOF",
        ] {
            assert!(!argv(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn an_unquoted_heredoc_body_runs_its_substitutions() {
        for body in [
            "cat <<EOF\n$(rm -rf x)\nEOF\necho done",
            "cat <<EOF\n`rm -rf x`\nEOF\necho done",
            "cat <<EOF\nhi $(echo a; rm -rf x) there\nEOF\necho done",
            "cat <<-EOF\n\t$(rm -rf x)\n\tEOF\necho done",
            "cat <<EOF\n$(rm -rf x)",
            "cat <<EOF\n$(echo a\nrm -rf x)\nEOF",
            "cat <<EOF\n`rm -rf y` and `rm -rf x`\nEOF",
            "cat <<EOF\n$(rm -rf y) and $(rm -rf x)\nEOF",
            "cat <<EOF\n\\\\$(rm -rf x)\nEOF",
        ] {
            assert!(
                argv(body)
                    .iter()
                    .any(|command| command == &["rm", "-rf", "x"]),
                "{body}: {:?}",
                argv(body)
            );
        }
        for body in [
            "cat <<'EOF'\n$(rm -rf x)\nEOF\necho done",
            "cat <<\"EOF\"\n$(rm -rf x)\nEOF\necho done",
            "cat <<\\EOF\n$(rm -rf x)\nEOF\necho done",
            "cat <<EOF\n\\$(rm -rf x)\nEOF\necho done",
            "cat <<EOF\nplain $HOME (text) it's\nEOF\necho done",
        ] {
            assert_eq!(argv(body), [vec!["cat"], vec!["echo", "done"]], "{body}");
        }
        assert_eq!(
            argv("cat <<EOF\n$(date)\nEOF\nrm -rf x"),
            [vec!["cat"], vec!["rm", "-rf", "x"], vec!["date"]]
        );
    }

    #[test]
    fn a_redirect_writes_unless_it_points_at_a_descriptor_or_a_harmless_device() {
        let first = |line: &str| commands(line).remove(0).redirects.remove(0);

        for line in [
            "cmd > out.txt",
            "cmd >> out.txt",
            "cmd >& out.txt",
            "cmd &> out.txt",
            "cmd 2>& out.txt",
            "cmd > /dev/sda",
            "cmd > /dev/disk2",
            "cmd >> /dev/nvme0n1",
            "cmd 2> /dev/sdb1",
            "cmd > /dev/null/x",
            "cmd > /dev/fd/x",
            "cmd > /dev/fd/",
            "cmd > 1",
            "cmd >> 2",
        ] {
            assert!(first(line).writes_file(), "{line}");
        }
        for line in [
            "cmd 2>&1",
            "cmd >&2",
            "cmd >&-",
            "cmd > /dev/null",
            "cmd 2> /dev/stderr",
            "cmd > /dev/stdout",
            "cmd > /dev/tty",
            "cmd > /dev/fd/3",
            "cmd < in.txt",
            "cmd <<< word",
        ] {
            assert!(!first(line).writes_file(), "{line}");
        }
        for line in [
            "cmd > out.txt",
            "cmd >& out.txt",
            "cmd 2> out.txt",
            "cmd &> out.txt",
            "cmd > /dev/sda",
        ] {
            assert!(first(line).overwrites(), "{line}");
        }
        for line in [
            "cmd >> /dev/sda",
            "cmd 2>> /dev/disk2",
            "cmd &>> /dev/nvme0n1",
        ] {
            assert!(first(line).overwrites(), "{line}");
        }
        for line in [
            "cmd >> out.txt",
            "cmd &>> out.txt",
            "cmd > /dev/null",
            "cmd >> /dev/null",
            "cmd >> /dev/stderr",
            "cmd 2>&1",
        ] {
            assert!(!first(line).overwrites(), "{line}");
        }
    }

    #[test]
    fn comments_and_assignments_are_left_out() {
        assert_eq!(
            argv("RUST_LOG=debug cargo run # start it\nls"),
            [vec!["cargo", "run"], vec!["ls"]]
        );
    }
}
