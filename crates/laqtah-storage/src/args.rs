//! Minimal command line parsing.
//!
//! The CLI surface is small and stable, so a hand written parser keeps the dependency list
//! short.

use anyhow::{Result, bail};
use std::collections::HashMap;

/// Parsed command line arguments.
#[derive(Debug, Default)]
pub struct Arguments {
    /// Positional arguments in order.
    pub positional: Vec<String>,
    values: HashMap<String, Vec<String>>,
}

/// Flags that do not take a value.
const BOOLEAN_FLAGS: &[&str] = &["help", "version"];

/// The application's own options that always take a value. Anything else may be a flag from the
/// interface toolkit, so a following `--flag` is not consumed as its value.
const VALUE_FLAGS: &[&str] =
    &["page", "open", "report", "target", "audio", "replay-seconds", "early-save-after", "warmup"];

/// Parses `--key value` and `--key=value` arguments.
pub fn parse(arguments: Vec<String>) -> Result<Arguments> {
    let mut parsed = Arguments::default();
    let mut iterator = arguments.into_iter().peekable();

    while let Some(argument) = iterator.next() {
        if argument == "-h" {
            parsed.values.entry("help".to_string()).or_default().push("true".to_string());
            continue;
        }

        if let Some(rest) = argument.strip_prefix("--") {
            let (key, inline_value) = match rest.split_once('=') {
                Some((key, value)) => (key.to_string(), Some(value.to_string())),
                None => (rest.to_string(), None),
            };

            if BOOLEAN_FLAGS.contains(&key.as_str()) {
                parsed
                    .values
                    .entry(key)
                    .or_default()
                    .push(inline_value.unwrap_or_else(|| "true".to_string()));
                continue;
            }

            let value = match inline_value {
                Some(value) => value,
                None => match iterator.peek() {
                    Some(value) if !value.starts_with('-') => iterator.next().unwrap(),
                    None | Some(_) if !VALUE_FLAGS.contains(&key.as_str()) => "true".to_string(),
                    None | Some(_) => bail!("the option --{key} needs a value"),
                },
            };
            parsed.values.entry(key).or_default().push(value);
            continue;
        }

        if argument.starts_with('-') && argument.len() > 1 {
            bail!("unknown option {argument}, options are written as --name value");
        }

        parsed.positional.push(argument);
    }

    Ok(parsed)
}

impl Arguments {
    /// The last value of an option, if it was given.
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(|values| values.last()).map(String::as_str)
    }

    /// Every value of an option, in the order they were given.
    pub fn values(&self, key: &str) -> Vec<&str> {
        self.values
            .get(key)
            .map(|values| values.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Whether an option was given at all.
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_positional_arguments_from_options() {
        let arguments = parse(
            ["capture", "save", "--seconds", "30", "--socket=/tmp/a.sock"]
                .into_iter()
                .map(String::from)
                .collect(),
        )
        .expect("parsing should succeed");

        assert_eq!(arguments.positional, vec!["capture", "save"]);
        assert_eq!(arguments.value("seconds"), Some("30"));
        assert_eq!(arguments.value("socket"), Some("/tmp/a.sock"));
        assert!(!arguments.has("missing"));
    }

    #[test]
    fn keeps_every_repeated_option() {
        let arguments =
            parse(["--audio", "one", "--audio", "two"].into_iter().map(String::from).collect())
                .expect("parsing should succeed");

        assert_eq!(arguments.values("audio"), vec!["one", "two"]);
    }

    #[test]
    fn fails_when_an_application_option_has_no_value() {
        let result = parse(vec!["--audio".to_string()]);

        assert!(result.is_err());
    }

    #[test]
    fn toolkit_flags_are_left_whole_for_the_interface() {
        let arguments = parse(
            ["--tree", "--snap", "out.png", "--list-scenes"]
                .into_iter()
                .map(String::from)
                .collect(),
        )
        .expect("parsing should succeed");

        assert!(arguments.positional.is_empty());
        assert_eq!(arguments.value("tree"), Some("true"));
        assert_eq!(arguments.value("snap"), Some("out.png"));
        assert_eq!(arguments.value("list-scenes"), Some("true"));
    }
}
