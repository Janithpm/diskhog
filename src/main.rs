use anyhow::Result;
use clap::Parser;
use colored::{Color, Colorize};
use humansize::{format_size, BINARY};
use indicatif::{ProgressBar, ProgressStyle};
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;
use walkdir::{DirEntry, WalkDir};

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const LIVE_TOP_K: usize = 10;

#[derive(Parser, Debug)]
#[command(name = "diskhog")]
#[command(about = "Find the largest files on your disk")]
struct Args {
    /// Folder path to scan (defaults to your home directory)
    #[arg(short, long)]
    path: Option<String>,

    /// Number of results to show
    #[arg(short, long, default_value_t = 100)]
    limit: usize,

    /// Minimum file size in bytes
    #[arg(long, default_value_t = 0)]
    min_size: u64,

    /// Exclude folders by name. Example: --exclude node_modules --exclude .git
    #[arg(long)]
    exclude: Vec<String>,
}

#[derive(Debug, Clone)]
struct FileEntry {
    name: String,
    path: PathBuf,
    size: u64,
}

fn main() -> Result<()> {
    let args = Args::parse();

    let use_style = io::stdout().is_terminal();
    colored::control::set_override(use_style);

    let scan_path: PathBuf = match args.path {
        Some(ref p) => PathBuf::from(p),
        None => dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("could not determine home directory; pass --path"))?,
    };

    println!(
        "{} {}",
        "Scanning:".bold(),
        scan_path.display().to_string().cyan()
    );
    println!(
        "{}",
        format!("(streaming top {} as we go)", LIVE_TOP_K).dimmed()
    );
    println!();

    let spinner = build_spinner(use_style);

    let mut files: Vec<FileEntry> = Vec::new();
    // Min-heap of size LIVE_TOP_K, keyed by size ascending so the smallest is on top
    // and easy to evict when a larger file arrives.
    let mut top_k: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
    let mut hit_counter: usize = 0;

    let walker = WalkDir::new(&scan_path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| should_scan_entry(entry, &args.exclude));

    for entry in walker.filter_map(|entry| entry.ok()) {
        let path = entry.path();

        spinner.set_message(truncate_text(&path.display().to_string(), 70));
        spinner.inc(1);

        if !path.is_file() {
            continue;
        }

        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };

        let size = metadata.len();

        if size < args.min_size {
            continue;
        }

        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "-".to_string());

        let file = FileEntry {
            name,
            path: path.to_path_buf(),
            size,
        };

        // Decide whether this file enters the live top-K and should be streamed.
        let enters_top_k = if top_k.len() < LIVE_TOP_K {
            true
        } else {
            top_k
                .peek()
                .map(|Reverse((min_size, _))| size > *min_size)
                .unwrap_or(true)
        };

        let idx = files.len();
        files.push(file);

        if enters_top_k {
            if top_k.len() == LIVE_TOP_K {
                top_k.pop();
            }
            top_k.push(Reverse((size, idx)));
            hit_counter += 1;
            print_live_hit(&spinner, hit_counter, &files[idx], use_style);
        }
    }

    let total_seen = spinner.position();
    spinner.finish_and_clear();
    println!(
        "{} {} entries, {} matched",
        "Scanned:".bold(),
        total_seen.to_string().cyan(),
        files.len().to_string().green(),
    );
    println!();

    files.sort_by(|a, b| b.size.cmp(&a.size));

    print_table(&files, args.limit);

    Ok(())
}

fn build_spinner(enabled: bool) -> ProgressBar {
    if !enabled {
        return ProgressBar::hidden();
    }

    let spinner = ProgressBar::new_spinner();
    spinner.enable_steady_tick(Duration::from_millis(80));
    spinner.set_style(
        ProgressStyle::with_template("{spinner:.green} {pos} files  {wide_msg:.dim}")
            .unwrap()
            .tick_strings(&["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "✓"]),
    );
    spinner
}

fn print_live_hit(spinner: &ProgressBar, n: usize, file: &FileEntry, use_style: bool) {
    let size_text = format_size(file.size, BINARY);
    let size_colored = if use_style {
        size_text.color(size_color(file.size)).bold().to_string()
    } else {
        size_text
    };
    let path_text = path_to_string(&file.path);
    let line = format!(
        "  {} {:>12}  {}",
        format!("#{:<4}", n).dimmed(),
        size_colored,
        path_text.dimmed(),
    );
    spinner.println(line);
}

fn pad_right(value: &str, width: usize) -> String {
    let char_count = value.chars().count();
    if char_count >= width {
        value.to_string()
    } else {
        format!("{}{}", value, " ".repeat(width - char_count))
    }
}

fn should_scan_entry(entry: &DirEntry, exclude: &[String]) -> bool {
    let file_name = entry.file_name().to_string_lossy();

    !exclude.iter().any(|excluded| file_name == excluded.as_str())
}

fn print_table(files: &[FileEntry], limit: usize) {
    let shown = &files[..files.len().min(limit)];

    let index_width = shown.len().to_string().len().max(1);
    let size_width = 12;
    let name_width = shown
        .iter()
        .map(|file| file.name.chars().count())
        .max()
        .unwrap_or(0)
        .max("File Name".len());

    let header = format!(
        "{:<index_width$} {:<name_width$} {:>size_width$}  {}",
        "#",
        "File Name",
        "Size",
        "Path",
        index_width = index_width,
        name_width = name_width,
        size_width = size_width,
    );
    println!("{}", header.bold().underline());

    for (index, file) in shown.iter().enumerate() {
        let path = path_to_string(&file.path);
        let size_text = format_size(file.size, BINARY);
        let size_colored = size_text.color(size_color(file.size)).bold();

        let index_cell = format!("{:<index_width$}", index + 1, index_width = index_width);
        let name_cell = pad_right(&file.name, name_width);
        let size_cell = format!("{:>size_width$}", size_colored, size_width = size_width);

        println!(
            "{} {} {}  {}",
            index_cell.dimmed(),
            name_cell,
            size_cell,
            path.dimmed(),
        );
    }

    println!();
    println!(
        "{} {} result(s)",
        "Showing".bold(),
        files.len().min(limit).to_string().green(),
    );
}

fn size_color(size: u64) -> Color {
    if size >= GIB {
        Color::Red
    } else if size >= 100 * MIB {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn truncate_text(value: &str, max_len: usize) -> String {
    let char_count = value.chars().count();

    if char_count <= max_len {
        return value.to_string();
    }

    if max_len <= 3 {
        return ".".repeat(max_len);
    }

    let truncated: String = value.chars().take(max_len - 3).collect();
    format!("{}...", truncated)
}

fn path_to_string(path: &Path) -> String {
    path.display().to_string()
}
