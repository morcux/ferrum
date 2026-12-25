//! cargo run -p git --example scan -- <folder>
fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    let t = std::time::Instant::now();
    let repos = git::Repo::discover_all(&root, 1, &["node_modules".into()]);
    println!("discovered {} repos in {:?}", repos.len(), t.elapsed());
    let t = std::time::Instant::now();
    for r in &repos {
        let st = r.status().map(|s| s.len()).unwrap_or(0);
        println!(
            "  {:40} {:24} {} changes",
            r.name(),
            r.branch().unwrap_or_default(),
            st
        );
    }
    println!("status for all in {:?}", t.elapsed());
}
