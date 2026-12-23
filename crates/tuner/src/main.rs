//! `tune --preset <name> …`: see `tb_tuner::tune::USAGE` and TUNING.md.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", tb_tuner::tune::USAGE);
        return;
    }
    if let Err(e) = tb_tuner::tune::run(&args) {
        eprintln!("tune: {e}");
        std::process::exit(2);
    }
}
