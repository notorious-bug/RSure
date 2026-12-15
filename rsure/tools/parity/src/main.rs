//! WS-02: compares each feature's numbers between a Sure database and RSure's copy of it.

mod checks;

use std::path::Path;

fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [check, sure, rsure] = args.as_slice()
        && check == "dashboard"
    {
        checks::ws20::compare(Path::new(sure), Path::new(rsure))?;
        println!("Dashboard sections and chart data match");
        return Ok(());
    }
    anyhow::bail!("usage: parity dashboard <sure-dashboard.html> <rsure-dashboard.html>")
}
