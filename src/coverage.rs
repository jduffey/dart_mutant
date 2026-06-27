//! LCOV coverage parsing and mutation classification.

use crate::mutation::Mutation;
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use tracing::{debug, info};

const PACKAGE_ROOTS: &[&str] = &["lib", "bin", "test", "integration_test", "tool", "web"];

#[derive(Debug, Clone)]
pub(crate) struct CoverageMap {
    lines_by_file: HashMap<PathBuf, HashSet<usize>>,
}

#[derive(Debug, Clone)]
pub(crate) struct CoveragePartition {
    pub(crate) covered: Vec<Mutation>,
    pub(crate) uncovered: Vec<Mutation>,
}

#[derive(Debug)]
struct LcovRecord {
    source: PathBuf,
    lines: HashSet<usize>,
}

#[derive(Debug)]
struct DiscoveredFile {
    absolute: PathBuf,
    relative: Option<PathBuf>,
}

impl CoverageMap {
    pub(crate) fn from_lcov_file(
        coverage_file: &Path,
        project_root: &Path,
        dart_files: &[PathBuf],
    ) -> Result<Self> {
        let contents = std::fs::read_to_string(coverage_file)
            .with_context(|| format!("Failed to read LCOV file: {}", coverage_file.display()))?;
        Ok(Self::from_lcov(&contents, project_root, dart_files))
    }

    pub(crate) fn from_lcov(contents: &str, project_root: &Path, dart_files: &[PathBuf]) -> Self {
        let records = parse_lcov_records(contents);
        let discovered = discovered_files(project_root, dart_files);
        let lines_by_file = map_records_to_files(&records, &discovered);
        info!(
            records = records.len(),
            files = lines_by_file.len(),
            "parsed LCOV coverage"
        );
        Self { lines_by_file }
    }

    pub(crate) fn is_covered(&self, mutation: &Mutation, project_root: &Path) -> bool {
        let file = absolute_path(project_root, &mutation.location.file);
        self.lines_by_file
            .get(&file)
            .is_some_and(|lines| lines.contains(&mutation.location.start_line))
    }
}

impl CoveragePartition {
    pub(crate) fn from_mutations(
        mutations: &[Mutation],
        coverage: &CoverageMap,
        project_root: &Path,
    ) -> Self {
        let (covered, uncovered) = mutations
            .iter()
            .cloned()
            .partition(|m| coverage.is_covered(m, project_root));
        Self { covered, uncovered }
    }
}

fn parse_lcov_records(contents: &str) -> Vec<LcovRecord> {
    let mut records = Vec::new();
    let mut source = None;
    let mut lines = HashSet::new();
    for line in contents.lines() {
        apply_lcov_line(line, &mut source, &mut lines, &mut records);
    }
    push_record(&mut records, source, lines);
    records
}

fn apply_lcov_line(
    line: &str,
    source: &mut Option<PathBuf>,
    lines: &mut HashSet<usize>,
    records: &mut Vec<LcovRecord>,
) {
    if let Some(path) = line.strip_prefix("SF:") {
        push_record(records, source.take(), std::mem::take(lines));
        *source = Some(PathBuf::from(path));
    } else if let Some(line_number) = covered_line_number(line) {
        lines.insert(line_number);
    } else if line == "end_of_record" {
        push_record(records, source.take(), std::mem::take(lines));
    }
}

fn covered_line_number(line: &str) -> Option<usize> {
    let mut parts = line.strip_prefix("DA:")?.split(',');
    let line_number = parts.next()?.parse().ok()?;
    let hit_count = parts.next()?.parse::<u64>().ok()?;
    (hit_count > 0).then_some(line_number)
}

fn push_record(records: &mut Vec<LcovRecord>, source: Option<PathBuf>, lines: HashSet<usize>) {
    if let Some(source) = source.filter(|_| !lines.is_empty()) {
        records.push(LcovRecord { source, lines });
    }
}

fn discovered_files(project_root: &Path, dart_files: &[PathBuf]) -> Vec<DiscoveredFile> {
    dart_files
        .iter()
        .map(|file| DiscoveredFile {
            absolute: absolute_path(project_root, file),
            relative: relative_path(project_root, file),
        })
        .collect()
}

fn map_records_to_files(
    records: &[LcovRecord],
    discovered: &[DiscoveredFile],
) -> HashMap<PathBuf, HashSet<usize>> {
    let mut mapped = HashMap::new();
    for record in records {
        add_record_to_matching_files(record, discovered, &mut mapped);
    }
    mapped
}

fn add_record_to_matching_files(
    record: &LcovRecord,
    discovered: &[DiscoveredFile],
    mapped: &mut HashMap<PathBuf, HashSet<usize>>,
) {
    for file in discovered
        .iter()
        .filter(|file| source_matches(&record.source, file))
    {
        debug!(source = %record.source.display(), file = %file.absolute.display(), "matched LCOV source");
        mapped
            .entry(file.absolute.clone())
            .or_default()
            .extend(record.lines.iter().copied());
    }
}

fn source_matches(source: &Path, file: &DiscoveredFile) -> bool {
    let source = normalize_path(source);
    exact_source_match(&source, file)
        || package_tail(&source).is_some_and(|tail| relative_or_suffix_match(&tail, file))
        || relative_or_suffix_match(&source, file)
}

fn exact_source_match(source: &Path, file: &DiscoveredFile) -> bool {
    source == file.absolute || file.relative.as_ref().is_some_and(|r| source == r)
}

fn relative_or_suffix_match(source: &Path, file: &DiscoveredFile) -> bool {
    path_ends_with(&file.absolute, source)
        || file
            .relative
            .as_ref()
            .is_some_and(|r| r == source || path_ends_with(r, source))
}

fn absolute_path(project_root: &Path, file: &Path) -> PathBuf {
    normalize_path(&if file.is_absolute() {
        file.to_path_buf()
    } else {
        project_root.join(file)
    })
}

fn relative_path(project_root: &Path, file: &Path) -> Option<PathBuf> {
    absolute_path(project_root, file)
        .strip_prefix(normalize_path(project_root))
        .map(Path::to_path_buf)
        .ok()
}

fn package_tail(path: &Path) -> Option<PathBuf> {
    let components = normal_components(path);
    let index = components.iter().position(|c| is_package_root(c))?;
    Some(components[index..].iter().collect())
}

fn is_package_root(component: &OsString) -> bool {
    component
        .to_str()
        .is_some_and(|name| PACKAGE_ROOTS.contains(&name))
}

fn path_ends_with(path: &Path, suffix: &Path) -> bool {
    let path = normal_components(path);
    let suffix = normal_components(suffix);
    suffix.len() <= path.len() && path[path.len() - suffix.len()..] == suffix
}

fn normal_components(path: &Path) -> Vec<OsString> {
    normalize_path(path)
        .components()
        .filter_map(normal_component)
        .collect()
}

fn normal_component(component: Component<'_>) -> Option<OsString> {
    matches!(component, Component::Normal(_)).then(|| component.as_os_str().to_os_string())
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
    fn parses_only_covered_lcov_lines() {
        let files = vec![PathBuf::from("/repo/app/lib/calc.dart")];
        let coverage = CoverageMap::from_lcov(lcov("lib/calc.dart"), root(), &files);
        assert!(coverage.is_covered(&mutation_at("lib/calc.dart", 10), root()));
        assert!(!coverage.is_covered(&mutation_at("lib/calc.dart", 11), root()));
    }

    #[test]
    fn absolute_temp_lcov_path_matches_package_relative_file() {
        let files = vec![PathBuf::from("/repo/app/lib/calc.dart")];
        let lcov = lcov("/tmp/flutter_test_abc/app/lib/calc.dart");
        let coverage = CoverageMap::from_lcov(lcov, root(), &files);
        assert!(coverage.is_covered(&mutation_at("lib/calc.dart", 10), root()));
    }

    #[test]
    fn partitions_uncovered_mutations_before_execution() {
        let files = vec![PathBuf::from("/repo/app/lib/calc.dart")];
        let coverage = CoverageMap::from_lcov(lcov("lib/calc.dart"), root(), &files);
        let mutations = vec![
            mutation_at("lib/calc.dart", 10),
            mutation_at("lib/calc.dart", 12),
        ];
        let partition = CoveragePartition::from_mutations(&mutations, &coverage, root());
        assert_eq!(partition.covered.len(), 1);
        assert_eq!(partition.uncovered.len(), 1);
        assert_eq!(partition.uncovered[0].location.start_line, 12);
    }

    fn lcov(source: &str) -> &'static str {
        match source {
            "lib/calc.dart" => "TN:\nSF:lib/calc.dart\nDA:10,1\nDA:11,0\nend_of_record\n",
            _ => "TN:\nSF:/tmp/flutter_test_abc/app/lib/calc.dart\nDA:10,3\nend_of_record\n",
        }
    }

    fn root() -> &'static Path {
        Path::new("/repo/app")
    }

    fn mutation_at(file: &str, line: usize) -> Mutation {
        Mutation {
            id: format!("m-{line}"),
            location: SourceLocation {
                file: PathBuf::from(file),
                start_line: line,
                start_col: 1,
                end_line: line,
                end_col: 2,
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
