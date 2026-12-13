//! Renders the native surfaces (overlay states, toast, recording bar) to PNGs in .shots/native.
//!
//!   cargo run -p snip-native --example preview

use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let dir = std::env::current_dir().unwrap().join(".shots").join("native");
    std::fs::create_dir_all(&dir).unwrap();
    match snip_native::render_previews(&dir) {
        Ok(files) => {
            for f in files {
                println!("{}", f.display());
            }
        }
        Err(e) => {
            eprintln!("preview failed: {e}");
            std::process::exit(1);
        }
    }
}
