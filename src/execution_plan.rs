//! Mutation execution planning.

use crate::cli::Args;
use crate::coverage::{CoverageMap, CoveragePartition};
use crate::mutation::{self, Mutation};
use crate::runner;
use anyhow::{Context, Result};
use std::path::Path;
use tracing::info;

#[derive(Debug)]
pub(crate) struct MutationExecutionPlan {
    pub(crate) covered: Vec<Mutation>,
    pub(crate) no_coverage_results: Vec<runner::MutantTestResult>,
}

impl MutationExecutionPlan {
    pub(crate) fn create(
        mutations: &[Mutation],
        args: &Args,
        dart_files: &[std::path::PathBuf],
        project_root: Option<&Path>,
    ) -> Result<Self> {
        match args.coverage_file.as_deref() {
            Some(file) => Self::with_coverage(mutations, file, project_root, dart_files),
            None => Ok(Self::without_coverage(mutations)),
        }
    }

    pub(crate) fn sample(&self, sample_size: Option<usize>) -> Vec<Mutation> {
        sample_size.map_or_else(
            || self.covered.clone(),
            |size| mutation::sample_mutations(&self.covered, size),
        )
    }

    fn without_coverage(mutations: &[Mutation]) -> Self {
        Self {
            covered: mutations.to_vec(),
            no_coverage_results: Vec::new(),
        }
    }

    fn with_coverage(
        mutations: &[Mutation],
        coverage_file: &Path,
        project_root: Option<&Path>,
        dart_files: &[std::path::PathBuf],
    ) -> Result<Self> {
        let root = project_root.context("Project root was not resolved")?;
        let coverage = CoverageMap::from_lcov_file(coverage_file, root, dart_files)?;
        Ok(Self::from_partition(CoveragePartition::from_mutations(
            mutations, &coverage, root,
        )))
    }

    fn from_partition(partition: CoveragePartition) -> Self {
        info!(
            covered = partition.covered.len(),
            no_coverage = partition.uncovered.len(),
            "classified mutations with LCOV coverage"
        );
        Self {
            covered: partition.covered,
            no_coverage_results: no_coverage_results(partition.uncovered),
        }
    }
}

fn no_coverage_results(mutations: Vec<Mutation>) -> Vec<runner::MutantTestResult> {
    mutations
        .into_iter()
        .map(runner::MutantTestResult::no_coverage)
        .collect()
}
