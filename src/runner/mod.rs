//! Mutation test runner with parallel execution
//!
//! This module handles running tests against mutated code and collecting results.

pub use crate::mutation::{MutantStatus, Mutation};
use crate::test_command::{MutantCommandContext, TestCommand};
use anyhow::Result;
use indicatif::ProgressBar;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::timeout;
use tracing::{debug, info, warn};

/// RAII guard that restores a file to its original content on drop
struct FileRestoreGuard {
    path: PathBuf,
    original_content: String,
}

impl Drop for FileRestoreGuard {
    fn drop(&mut self) {
        if let Err(e) = std::fs::write(&self.path, &self.original_content) {
            tracing::warn!(path = %self.path.display(), error = %e, "failed to restore file");
        }
    }
}

#[derive(Debug, Default)]
struct ProgressStats {
    total: usize,
    tested: usize,
    killed: usize,
    survived: usize,
    timeout: usize,
}

impl ProgressStats {
    fn new(total: usize) -> Self {
        Self {
            total,
            ..Self::default()
        }
    }

    fn record(&mut self, status: MutantStatus) -> String {
        self.tested += 1;
        match status {
            MutantStatus::Killed => self.killed += 1,
            MutantStatus::Survived => self.survived += 1,
            MutantStatus::Timeout => self.timeout += 1,
            _ => {}
        }
        self.message()
    }

    fn message(&self) -> String {
        format!(
            "Mutants tested: {}/{}; Survived: {}; Timeout: {}; Killed: {}",
            self.tested, self.total, self.survived, self.timeout, self.killed
        )
    }
}

/// Result of testing a single mutation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MutantTestResult {
    pub mutation: Mutation,
    pub status: MutantStatus,
    pub duration: Duration,
    pub output: Option<String>,
    pub error: Option<String>,
}

impl MutantTestResult {
    pub(crate) fn no_coverage(mutation: Mutation) -> Self {
        Self {
            mutation,
            status: MutantStatus::NoCoverage,
            duration: Duration::ZERO,
            output: None,
            error: Some("Line was not covered by the supplied LCOV file".to_owned()),
        }
    }
}

/// Type alias for per-file locks to prevent concurrent mutations on same file
type FileLocks = Arc<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>>;

/// Get or create a lock for a specific file
async fn get_file_lock(file_locks: &FileLocks, file_path: &Path) -> Arc<Mutex<()>> {
    let mut locks = file_locks.lock().await;
    locks
        .entry(file_path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Outcome of the pre-flight baseline test run on unmutated code.
#[derive(Debug)]
pub enum BaselineStatus {
    /// The unmutated test suite passes — safe to run mutation testing.
    Passing,
    /// The unmutated test suite fails; `details` holds captured output.
    Failing {
        /// Captured stdout/stderr (or a timeout note) explaining the failure.
        details: String,
    },
}

/// Run the test suite once against unmutated code to confirm a green baseline.
///
/// Implements [RUNNER-BASELINE]. Mutation scores are meaningless when the suite
/// already fails on unmutated code (every mutant would appear "killed"), so
/// callers MUST abort when this returns [`BaselineStatus::Failing`].
pub async fn verify_baseline(
    project_path: &Path,
    timeout_secs: u64,
    test_command: &TestCommand,
) -> Result<BaselineStatus> {
    info!(project = %project_path.display(), timeout_secs, "verifying baseline test suite");
    let timeout_duration = Duration::from_secs(timeout_secs);
    match timeout(timeout_duration, test_command.run(project_path, None)).await {
        Ok(Ok(output)) if output.exit_code == 0 => {
            info!("baseline passed — proceeding with mutation testing");
            Ok(BaselineStatus::Passing)
        }
        Ok(Ok(output)) => {
            let exit_code = output.exit_code;
            warn!(exit_code, "baseline test suite failed on unmutated code");
            Ok(BaselineStatus::Failing {
                details: format!("{}{}", output.stdout, output.stderr),
            })
        }
        Ok(Err(error)) => Err(error),
        Err(_) => {
            warn!(timeout_secs, "baseline test run timed out");
            Ok(BaselineStatus::Failing {
                details: format!("baseline test run timed out after {timeout_secs}s"),
            })
        }
    }
}

/// Run mutation tests in parallel
///
/// Mutations are run in parallel, but mutations targeting the same file
/// are serialized to prevent race conditions where one mutation overwrites
/// another's changes.
pub async fn run_mutation_tests(
    project_path: &Path,
    mutations: &[Mutation],
    test_command: &TestCommand,
    parallel_jobs: usize,
    timeout_secs: u64,
    progress: ProgressBar,
    verbose_progress: bool,
) -> Result<Vec<MutantTestResult>> {
    info!(
        mutations = mutations.len(),
        parallel_jobs,
        timeout_secs,
        project = %project_path.display(),
        "running mutation tests"
    );
    let semaphore = Arc::new(Semaphore::new(parallel_jobs));
    let project_path = Arc::new(project_path.to_path_buf());
    let test_command = Arc::new(test_command.clone());
    let timeout_duration = Duration::from_secs(timeout_secs);

    // Per-file locks to prevent concurrent mutations on the same file
    let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));

    let progress_stats = Arc::new(StdMutex::new(ProgressStats::new(mutations.len())));

    let handles: Vec<_> = mutations
        .iter()
        .map(|mutation| {
            let mutation = mutation.clone();
            let semaphore = semaphore.clone();
            let project_path = project_path.clone();
            let test_command = test_command.clone();
            let progress = progress.clone();
            let progress_stats = progress_stats.clone();
            let file_locks = file_locks.clone();

            tokio::spawn(async move {
                let Ok(_permit) = semaphore.acquire().await else {
                    return MutantTestResult {
                        mutation: mutation.clone(),
                        status: MutantStatus::Error,
                        duration: Duration::ZERO,
                        output: None,
                        error: Some("Failed to acquire semaphore".to_owned()),
                    };
                };

                // Acquire per-file lock to prevent concurrent mutations on same file
                let file_lock = get_file_lock(&file_locks, &mutation.location.file).await;
                let _file_guard = file_lock.lock().await;

                let result =
                    test_single_mutation(&project_path, &mutation, &test_command, timeout_duration)
                        .await;

                update_progress(&progress_stats, &progress, result.status, verbose_progress);

                result
            })
        })
        .collect();

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        results.push(handle.await?);
    }

    let stats = progress_stats.lock().unwrap_or_else(|e| e.into_inner());
    info!(
        killed = stats.killed,
        survived = stats.survived,
        timeout = stats.timeout,
        tested = stats.tested,
        total = results.len(),
        "mutation test run complete"
    );
    Ok(results)
}

fn update_progress(
    progress_stats: &Arc<StdMutex<ProgressStats>>,
    progress: &ProgressBar,
    status: MutantStatus,
    verbose_progress: bool,
) {
    let update = format_progress_update(progress_stats, status);
    progress.set_message(update.clone());
    progress.inc(1);
    if verbose_progress {
        progress.println(update);
    }
}

fn format_progress_update(
    progress_stats: &Arc<StdMutex<ProgressStats>>,
    status: MutantStatus,
) -> String {
    let mut stats = progress_stats.lock().unwrap_or_else(|e| e.into_inner());
    stats.record(status)
}

/// Test a single mutation
async fn test_single_mutation(
    project_path: &Path,
    mutation: &Mutation,
    test_command: &TestCommand,
    timeout_duration: Duration,
) -> MutantTestResult {
    let start = Instant::now();

    // Read the original file
    let file_path = &mutation.location.file;
    debug!(
        file = %file_path.display(),
        line = mutation.location.start_line,
        operator = ?mutation.operator,
        original = %mutation.original,
        mutated = %mutation.mutated,
        "testing mutation"
    );
    let original_source = match std::fs::read_to_string(file_path) {
        Ok(s) => s,
        Err(e) => {
            warn!(file = %file_path.display(), error = %e, "failed to read file for mutation");
            return MutantTestResult {
                mutation: mutation.clone(),
                status: MutantStatus::Error,
                duration: start.elapsed(),
                output: None,
                error: Some(format!("Failed to read file: {}", e)),
            };
        }
    };

    // Apply the mutation
    let mutated_source = mutation.apply(&original_source);

    // Create RAII guard to restore file on any exit path (including panic)
    let _restore_guard = FileRestoreGuard {
        path: file_path.clone(),
        original_content: original_source,
    };

    // Write the mutated file
    if let Err(e) = std::fs::write(file_path, &mutated_source) {
        warn!(file = %file_path.display(), error = %e, "failed to write mutated file");
        return MutantTestResult {
            mutation: mutation.clone(),
            status: MutantStatus::Error,
            duration: start.elapsed(),
            output: None,
            error: Some(format!("Failed to write mutated file: {}", e)),
        };
    }

    let context = MutantCommandContext::new(project_path, mutation);
    let test_result = timeout(
        timeout_duration,
        test_command.run(project_path, Some(&context)),
    )
    .await;

    // File will be restored by _restore_guard when it goes out of scope

    // Interpret the result
    let (status, output, error) = match test_result {
        Ok(Ok(output)) => {
            if output.exit_code == 0 {
                // Tests passed - mutation survived (bad!)
                (MutantStatus::Survived, Some(output.stdout), None)
            } else {
                // Tests failed - mutation killed (good!)
                (
                    MutantStatus::Killed,
                    Some(output.stdout),
                    Some(output.stderr),
                )
            }
        }
        Ok(Err(e)) => (MutantStatus::Error, None, Some(e.to_string())),
        Err(_) => {
            // Timeout - counts as killed (infinite loop protection)
            (
                MutantStatus::Timeout,
                None,
                Some("Test timed out".to_string()),
            )
        }
    };

    let duration = start.elapsed();
    debug!(
        file = %file_path.display(),
        line = mutation.location.start_line,
        ?status,
        elapsed_ms = duration.as_millis(),
        "mutation result"
    );
    if let Some(error) = error.as_deref().filter(|_| status == MutantStatus::Error) {
        warn!(file = %file_path.display(), error, "mutation test errored");
    }

    MutantTestResult {
        mutation: mutation.clone(),
        status,
        duration,
        output,
        error,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::mutation::{MutationOperator, SourceLocation};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn create_test_mutation() -> Mutation {
        Mutation {
            id: "test".to_string(),
            location: SourceLocation {
                file: PathBuf::from("/tmp/test.dart"),
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 2,
                byte_start: 0,
                byte_end: 1,
            },
            operator: MutationOperator::Arithmetic,
            original: "+".to_string(),
            mutated: "-".to_string(),
            description: "test".to_string(),
            replacements: vec!["-".to_string()],
            ai_suggested: false,
            ai_confidence: None,
        }
    }

    #[allow(dead_code)]
    fn create_mutation_for_file(file: &Path, id: &str) -> Mutation {
        Mutation {
            id: id.to_string(),
            location: SourceLocation {
                file: file.to_path_buf(),
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 2,
                byte_start: 0,
                byte_end: 1,
            },
            operator: MutationOperator::Arithmetic,
            original: "+".to_string(),
            mutated: "-".to_string(),
            description: format!("mutation {}", id),
            replacements: vec!["-".to_string()],
            ai_suggested: false,
            ai_confidence: None,
        }
    }

    fn create_mutation_at(file: &Path, id: &str, line: usize) -> Mutation {
        Mutation {
            id: id.to_string(),
            location: SourceLocation {
                file: file.to_path_buf(),
                start_line: line,
                start_col: 2,
                end_line: line,
                end_col: 3,
                byte_start: 1,
                byte_end: 2,
            },
            operator: MutationOperator::Arithmetic,
            original: "+".to_string(),
            mutated: "-".to_string(),
            description: format!("mutation {}", id),
            replacements: vec!["-".to_string()],
            ai_suggested: false,
            ai_confidence: None,
        }
    }

    #[test]
    fn test_mutation_creation() {
        let mutation = create_test_mutation();
        assert_eq!(mutation.id, "test");
        assert_eq!(mutation.original, "+");
        assert_eq!(mutation.mutated, "-");
    }

    #[test]
    fn test_progress_stats_message_updates_per_mutant() {
        let progress_stats = Arc::new(StdMutex::new(ProgressStats::new(505)));

        let first = format_progress_update(&progress_stats, MutantStatus::Survived);
        assert_eq!(
            first,
            "Mutants tested: 1/505; Survived: 1; Timeout: 0; Killed: 0"
        );

        let second = format_progress_update(&progress_stats, MutantStatus::Timeout);
        assert_eq!(
            second,
            "Mutants tested: 2/505; Survived: 1; Timeout: 1; Killed: 0"
        );

        let third = format_progress_update(&progress_stats, MutantStatus::Killed);
        assert_eq!(
            third,
            "Mutants tested: 3/505; Survived: 1; Timeout: 1; Killed: 1"
        );
    }

    #[tokio::test]
    async fn custom_test_command_is_used_for_mutants() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("calc.dart");
        std::fs::write(&file, "a+b")?;
        let command = TestCommand::parse("sh -c 'printf custom > marker.txt'")?;

        let results = run_mutation_tests(
            temp.path(),
            &[create_mutation_at(&file, "custom-command", 1)],
            &command,
            1,
            5,
            ProgressBar::hidden(),
            false,
        )
        .await?;

        assert_eq!(results[0].status, MutantStatus::Survived);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("marker.txt"))?,
            "custom"
        );
        assert_eq!(std::fs::read_to_string(file)?, "a+b");
        Ok(())
    }

    #[tokio::test]
    async fn mutant_environment_variables_are_passed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let lib_dir = temp.path().join("lib");
        std::fs::create_dir(&lib_dir)?;
        let file = lib_dir.join("calc.dart");
        std::fs::write(&file, "a+b")?;
        let command = TestCommand::parse(env_capture_command())?;

        run_mutation_tests(
            temp.path(),
            &[create_mutation_at(&file, "env-mutant", 9)],
            &command,
            1,
            5,
            ProgressBar::hidden(),
            false,
        )
        .await?;

        let captured = std::fs::read_to_string(temp.path().join("env.txt"))?;
        assert_eq!(
            captured,
            "env-mutant|lib/calc.dart|9|2|Arithmetic Operator|+|-"
        );
        Ok(())
    }

    fn env_capture_command() -> &'static str {
        r#"sh -c 'printf "%s|%s|%s|%s|%s|%s|%s" "$DART_MUTANT_ID" "$DART_MUTANT_FILE" "$DART_MUTANT_LINE" "$DART_MUTANT_COLUMN" "$DART_MUTANT_OPERATOR" "$DART_MUTANT_ORIGINAL" "$DART_MUTANT_REPLACEMENT" > env.txt'"#
    }

    #[tokio::test]
    async fn test_file_lock_creation() {
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));
        let path = PathBuf::from("/tmp/test_file.dart");

        // Get lock for a file
        let lock1 = get_file_lock(&file_locks, &path).await;

        // Same file should return same lock
        let lock2 = get_file_lock(&file_locks, &path).await;

        // They should be the same Arc (same memory address)
        assert!(Arc::ptr_eq(&lock1, &lock2));
    }

    #[tokio::test]
    async fn test_different_files_get_different_locks() {
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));
        let path1 = PathBuf::from("/tmp/file1.dart");
        let path2 = PathBuf::from("/tmp/file2.dart");

        let lock1 = get_file_lock(&file_locks, &path1).await;
        let lock2 = get_file_lock(&file_locks, &path2).await;

        // Different files should have different locks
        assert!(!Arc::ptr_eq(&lock1, &lock2));
    }

    #[tokio::test]
    async fn test_file_lock_prevents_concurrent_access() {
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));
        let path = PathBuf::from("/tmp/concurrent_test.dart");

        // Counter to track concurrent access
        let concurrent_count = Arc::new(AtomicU32::new(0));
        let max_concurrent = Arc::new(AtomicU32::new(0));

        let mut handles = Vec::new();

        // Spawn 10 tasks trying to access the same file
        for i in 0..10 {
            let file_locks = file_locks.clone();
            let path = path.clone();
            let concurrent_count = concurrent_count.clone();
            let max_concurrent = max_concurrent.clone();

            handles.push(tokio::spawn(async move {
                let file_lock = get_file_lock(&file_locks, &path).await;
                let _guard = file_lock.lock().await;

                // Increment counter (we're now accessing the "file")
                let current = concurrent_count.fetch_add(1, Ordering::SeqCst) + 1;

                // Track maximum concurrent access
                max_concurrent.fetch_max(current, Ordering::SeqCst);

                // Simulate some work
                tokio::time::sleep(Duration::from_millis(10)).await;

                // Decrement counter
                concurrent_count.fetch_sub(1, Ordering::SeqCst);

                i
            }));
        }

        // Wait for all tasks
        for handle in handles {
            handle.await.unwrap();
        }

        // Maximum concurrent access should be 1 (serialized)
        assert_eq!(
            max_concurrent.load(Ordering::SeqCst),
            1,
            "File lock should prevent concurrent access - max concurrent was {}",
            max_concurrent.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn test_different_files_can_be_accessed_concurrently() {
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));

        // Counter to track concurrent access
        let concurrent_count = Arc::new(AtomicU32::new(0));
        let max_concurrent = Arc::new(AtomicU32::new(0));

        let mut handles = Vec::new();

        // Spawn 10 tasks accessing DIFFERENT files
        for i in 0..10 {
            let file_locks = file_locks.clone();
            let path = PathBuf::from(format!("/tmp/file_{}.dart", i));
            let concurrent_count = concurrent_count.clone();
            let max_concurrent = max_concurrent.clone();

            handles.push(tokio::spawn(async move {
                let file_lock = get_file_lock(&file_locks, &path).await;
                let _guard = file_lock.lock().await;

                // Increment counter
                let current = concurrent_count.fetch_add(1, Ordering::SeqCst) + 1;

                // Track maximum concurrent access
                max_concurrent.fetch_max(current, Ordering::SeqCst);

                // Simulate some work - long enough to overlap
                tokio::time::sleep(Duration::from_millis(50)).await;

                // Decrement counter
                concurrent_count.fetch_sub(1, Ordering::SeqCst);

                i
            }));
        }

        // Wait for all tasks
        for handle in handles {
            handle.await.unwrap();
        }

        // Multiple files should be accessed concurrently
        assert!(
            max_concurrent.load(Ordering::SeqCst) > 1,
            "Different files should allow concurrent access - max concurrent was {}",
            max_concurrent.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn test_mixed_file_access_pattern() {
        // Test a realistic pattern: some mutations on same file, some on different files
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));

        let file_a = PathBuf::from("/tmp/file_a.dart");
        let file_b = PathBuf::from("/tmp/file_b.dart");

        let file_a_concurrent = Arc::new(AtomicU32::new(0));
        let file_a_max = Arc::new(AtomicU32::new(0));
        let file_b_concurrent = Arc::new(AtomicU32::new(0));
        let file_b_max = Arc::new(AtomicU32::new(0));

        let mut handles = Vec::new();

        // 5 tasks for file A
        for i in 0..5 {
            let file_locks = file_locks.clone();
            let path = file_a.clone();
            let concurrent = file_a_concurrent.clone();
            let max = file_a_max.clone();

            handles.push(tokio::spawn(async move {
                let file_lock = get_file_lock(&file_locks, &path).await;
                let _guard = file_lock.lock().await;

                let current = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(current, Ordering::SeqCst);

                tokio::time::sleep(Duration::from_millis(20)).await;

                concurrent.fetch_sub(1, Ordering::SeqCst);
                format!("A-{}", i)
            }));
        }

        // 5 tasks for file B
        for i in 0..5 {
            let file_locks = file_locks.clone();
            let path = file_b.clone();
            let concurrent = file_b_concurrent.clone();
            let max = file_b_max.clone();

            handles.push(tokio::spawn(async move {
                let file_lock = get_file_lock(&file_locks, &path).await;
                let _guard = file_lock.lock().await;

                let current = concurrent.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(current, Ordering::SeqCst);

                tokio::time::sleep(Duration::from_millis(20)).await;

                concurrent.fetch_sub(1, Ordering::SeqCst);
                format!("B-{}", i)
            }));
        }

        for handle in handles {
            handle.await.unwrap();
        }

        // Each file should only have 1 concurrent access
        assert_eq!(
            file_a_max.load(Ordering::SeqCst),
            1,
            "File A max concurrent should be 1"
        );
        assert_eq!(
            file_b_max.load(Ordering::SeqCst),
            1,
            "File B max concurrent should be 1"
        );
    }

    #[tokio::test]
    async fn test_lock_released_after_scope() {
        let file_locks: FileLocks = Arc::new(Mutex::new(HashMap::new()));
        let path = PathBuf::from("/tmp/release_test.dart");

        // Acquire and release lock in inner scope
        {
            let file_lock = get_file_lock(&file_locks, &path).await;
            let _guard = file_lock.lock().await;
            // Lock is held here
        }
        // Lock should be released

        // Should be able to acquire immediately
        let file_lock = get_file_lock(&file_locks, &path).await;
        let guard = file_lock.try_lock();

        assert!(
            guard.is_ok(),
            "Lock should be available after previous guard dropped"
        );
    }
}
