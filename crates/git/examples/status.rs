//! cargo run -p git --example status -- [path] [file-to-diff]
use git::{LineKind, Repo, gutter_marks};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().unwrap_or_else(|| ".".into());
    let Some(repo) = Repo::discover(&path)? else {
        println!("not a git repo");
        return Ok(());
    };
    println!(
        "{} @ {}",
        repo.root().display(),
        repo.branch().unwrap_or_else(|| "(unborn)".into())
    );
    for f in repo.status()? {
        println!(
            "  {} {:?} {}",
            if f.staged { "S" } else { " " },
            f.kind,
            f.path.display()
        );
    }
    if let Some(file) = args.next() {
        let hunks = repo.diff_file(&file)?;
        println!("\ngutter: {:?}", gutter_marks(&hunks));
        for h in hunks {
            println!(
                "@@ -{},{} +{},{} @@",
                h.old_start, h.old_lines, h.new_start, h.new_lines
            );
            for l in h.lines {
                let c = match l.kind {
                    LineKind::Added => '+',
                    LineKind::Removed => '-',
                    LineKind::Context => ' ',
                };
                println!("{c}{}", l.text);
            }
        }
    }
    Ok(())
}
