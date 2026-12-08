//! Each program links against the linker script every nife EL0 program uses, the `link.ld` that
//! `user_mode_runtime` delivers, so the loader finds it inside the image band of the address-space
//! map (milestone 206 (a program image has under 896 KiB)).

fn main() {
    for bin in ["ext4_server_program", "ext4_formatter"] {
        println!("cargo::rustc-link-arg-bin={bin}=-Tlink.ld");
        // Keep `_start` whatever the linker's ENTRY timing, as redoxfs_server does.
        println!("cargo::rustc-link-arg-bin={bin}=-u_start");
        // The kernel's loader wants program headers, not a build-id note.
        println!("cargo::rustc-link-arg-bin={bin}=--build-id=none");
    }
}
