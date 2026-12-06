use iremote_setup_shared::pack_installer;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("Usage: irpk-packer <stub.exe> <source_dir> <output_setup.exe>");
        std::process::exit(1);
    }
    let stub = Path::new(&args[1]);
    let src = Path::new(&args[2]);
    let out = Path::new(&args[3]);
    match pack_installer(stub, src, out) {
        Ok((files, bytes)) => {
            println!(
                "Packed {} files -> {} ({:.2} MB)",
                files,
                out.display(),
                bytes as f64 / (1024.0 * 1024.0)
            );
        }
        Err(err) => {
            eprintln!("Pack error: {err}");
            std::process::exit(1);
        }
    }
}
