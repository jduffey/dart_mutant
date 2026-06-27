//! Terminal summary rendering.

use crate::report::MutationResult;
use colored::{ColoredString, Colorize};

pub(crate) fn print_summary(result: &MutationResult, duration: std::time::Duration) {
    println!("\n{}", "═".repeat(70).bright_cyan());
    println!(
        "{}",
        "                        MUTATION TESTING RESULTS                        "
            .bright_white()
            .bold()
    );
    println!("{}\n", "═".repeat(70).bright_cyan());
    print_score(result.mutation_score);
    print_counts(result);
    print_totals(result, duration);
    println!("{}", "═".repeat(70).bright_cyan());
}

fn print_score(score: f64) {
    let score_color = score_color(score);
    let score_bar = create_score_bar(score);
    println!("  Mutation Score: {}", score_bar);
    let score_text = format_score_percentage(score);
    println!(
        "  {}\n",
        colorize_score_percentage(&score_text, score_color)
    );
}

fn print_counts(result: &MutationResult) {
    println!("  {} Killed:      {}", "●".green(), result.killed);
    println!("  {} Survived:    {}", "●".red(), result.survived);
    println!("  {} Timeout:     {}", "●".yellow(), result.timeout);
    println!("  {} No Coverage: {}", "●".dimmed(), result.no_coverage);
    println!("  {} Errors:      {}\n", "●".magenta(), result.errors);
    if result.timeout > 0 {
        println!(
            "  {} Timeout-heavy results may indicate overloaded test infrastructure.\n",
            "⚠".yellow()
        );
    }
}

fn print_totals(result: &MutationResult, duration: std::time::Duration) {
    println!(
        "  Total Mutants: {}",
        result.total.to_string().bright_white()
    );
    println!(
        "  Time Elapsed:  {}\n",
        format!("{:.2}s", duration.as_secs_f64()).bright_white()
    );
}

fn score_color(score: f64) -> &'static str {
    if score >= 80.0 {
        "green"
    } else if score >= 60.0 {
        "yellow"
    } else {
        "red"
    }
}

fn create_score_bar(score: f64) -> String {
    let width = 40;
    let filled = ((score / 100.0) * width as f64) as usize;
    let empty = width - filled;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(empty));
    colorize_score_bar(&bar, score).to_string()
}

fn colorize_score_bar(bar: &str, score: f64) -> ColoredString {
    if score >= 80.0 {
        bar.green()
    } else if score >= 60.0 {
        bar.yellow()
    } else {
        bar.red()
    }
}

fn format_score_percentage(score: f64) -> String {
    format!("{score:.2}%")
}

fn colorize_score_percentage(score_text: &str, score_color: &str) -> ColoredString {
    match score_color {
        "green" => score_text.green(),
        "yellow" => score_text.yellow(),
        _ => score_text.red(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_score_percentage_for_thirteen_of_sixteen_is_81_25_percent() {
        let score = (13.0 / 16.0) * 100.0;
        assert_eq!(format_score_percentage(score), "81.25%");
    }
}
