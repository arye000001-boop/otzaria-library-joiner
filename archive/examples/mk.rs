use archive_core::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let fmt = Format::from_id(&a[1]).unwrap();
    let level: i32 = a[2].parse().unwrap();
    let pw = if a.len() > 4 && !a[4].is_empty() {
        Some(a[4].clone())
    } else {
        None
    };
    let inputs: Vec<PathBuf> = a[5..].iter().map(PathBuf::from).collect();
    let r = create(
        &CreateOpts {
            inputs,
            out_dir: PathBuf::from(&a[3]),
            name: "t".into(),
            format: fmt,
            level,
            password: pw,
            split: None,
            overwrite: true,
        },
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    println!("{:?}", r);
}
