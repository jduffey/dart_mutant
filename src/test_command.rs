//! Test command parsing and execution.

use crate::mutation::Mutation;
use anyhow::{anyhow, Context, Result};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use tracing::trace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestCommand {
    program: String,
    args: Vec<String>,
    display: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestCommandOutput {
    pub(crate) exit_code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

#[derive(Debug, Clone)]
pub(crate) struct MutantCommandContext {
    env: Vec<(String, OsString)>,
}

impl TestCommand {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let words = shlex::split(raw).ok_or_else(|| command_parse_error(raw))?;
        Self::from_words(raw, words)
    }

    pub(crate) async fn run(
        &self,
        project_path: &Path,
        context: Option<&MutantCommandContext>,
    ) -> Result<TestCommandOutput> {
        trace!(project = %project_path.display(), command = %self.display, "spawning test command");
        let mut command = Command::new(&self.program);
        command.args(&self.args).current_dir(project_path);
        if let Some(context) = context {
            command.envs(context.env.iter().cloned());
        }
        collect_output(command).await
    }

    fn from_words(raw: &str, words: Vec<String>) -> Result<Self> {
        let mut words = words.into_iter();
        let program = words.next().ok_or_else(|| command_parse_error(raw))?;
        let args = words.collect();
        Ok(Self {
            program,
            args,
            display: raw.to_owned(),
        })
    }
}

impl MutantCommandContext {
    pub(crate) fn new(project_root: &Path, mutation: &Mutation) -> Self {
        let absolute_file = absolute_mutation_file(project_root, mutation);
        let display_file = display_mutation_file(project_root, mutation, &absolute_file);
        Self {
            env: mutant_env(project_root, mutation, &display_file, &absolute_file),
        }
    }
}

async fn collect_output(mut command: Command) -> Result<TestCommandOutput> {
    let output = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .context("Failed to run test command")?;
    Ok(TestCommandOutput {
        exit_code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn command_parse_error(raw: &str) -> anyhow::Error {
    anyhow!("Failed to parse --test-command as shell words: {raw}")
}

fn absolute_mutation_file(project_root: &Path, mutation: &Mutation) -> PathBuf {
    let file = &mutation.location.file;
    normalize_path(&if file.is_absolute() {
        file.clone()
    } else {
        project_root.join(file)
    })
}

fn display_mutation_file(project_root: &Path, mutation: &Mutation, absolute: &Path) -> PathBuf {
    absolute
        .strip_prefix(normalize_path(project_root))
        .map(Path::to_path_buf)
        .or_else(|_| {
            mutation
                .location
                .file
                .strip_prefix(project_root)
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(|_| mutation.location.file.clone())
}

fn mutant_env(
    project_root: &Path,
    mutation: &Mutation,
    display_file: &Path,
    absolute_file: &Path,
) -> Vec<(String, OsString)> {
    vec![
        env_pair("DART_MUTANT_ID", &mutation.id),
        env_path("DART_MUTANT_FILE", display_file),
        env_path("DART_MUTANT_FILE_ABSOLUTE", absolute_file),
        env_path("DART_MUTANT_PROJECT_ROOT", project_root),
        env_pair(
            "DART_MUTANT_LINE",
            &mutation.location.start_line.to_string(),
        ),
        env_pair(
            "DART_MUTANT_COLUMN",
            &mutation.location.start_col.to_string(),
        ),
        env_pair("DART_MUTANT_OPERATOR", mutation.operator.name()),
        env_pair("DART_MUTANT_ORIGINAL", &mutation.original),
        env_pair("DART_MUTANT_REPLACEMENT", &mutation.mutated),
    ]
}

fn env_pair(key: &str, value: &str) -> (String, OsString) {
    (key.to_owned(), OsString::from(value))
}

fn env_path(key: &str, value: &Path) -> (String, OsString) {
    (key.to_owned(), value.as_os_str().to_os_string())
}

fn normalize_path(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), push_component)
}

fn push_component(mut path: PathBuf, component: Component<'_>) -> PathBuf {
    match component {
        Component::CurDir => {}
        Component::ParentDir => {
            path.pop();
        }
        _ => path.push(component.as_os_str()),
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutation::{MutationOperator, SourceLocation};

    #[test]
    fn parses_default_command_into_argv() -> Result<()> {
        let command = TestCommand::parse("dart test --reporter=compact")?;
        assert_eq!(command.program, "dart");
        assert_eq!(command.args, ["test", "--reporter=compact"]);
        Ok(())
    }

    #[test]
    fn parses_quoted_command_arguments() -> Result<()> {
        let command = TestCommand::parse("flutter test --plain-name 'wheel spins'")?;
        assert_eq!(command.program, "flutter");
        assert_eq!(command.args, ["test", "--plain-name", "wheel spins"]);
        Ok(())
    }

    #[test]
    fn rejects_unclosed_quote() {
        assert!(TestCommand::parse("flutter test 'unterminated").is_err());
    }

    #[test]
    fn mutant_context_uses_project_relative_file() {
        let root = PathBuf::from("/repo/app");
        let mutation = mutation_at(root.join("lib/calc.dart"));
        let context = MutantCommandContext::new(&root, &mutation);
        assert_env(&context, "DART_MUTANT_FILE", "lib/calc.dart");
        assert_env(&context, "DART_MUTANT_LINE", "7");
        assert_env(&context, "DART_MUTANT_REPLACEMENT", "-");
    }

    fn assert_env(context: &MutantCommandContext, key: &str, expected: &str) {
        let actual = context.env.iter().find(|(k, _)| k == key);
        assert_eq!(
            actual.map(|(_, v)| v.to_string_lossy().to_string()),
            Some(expected.to_owned())
        );
    }

    fn mutation_at(file: PathBuf) -> Mutation {
        Mutation {
            id: "m-1".to_owned(),
            location: SourceLocation {
                file,
                start_line: 7,
                start_col: 3,
                end_line: 7,
                end_col: 4,
                byte_start: 0,
                byte_end: 1,
            },
            operator: MutationOperator::Arithmetic,
            original: "+".to_owned(),
            mutated: "-".to_owned(),
            description: "test".to_owned(),
            replacements: vec!["-".to_owned()],
            ai_suggested: false,
            ai_confidence: None,
        }
    }
}
