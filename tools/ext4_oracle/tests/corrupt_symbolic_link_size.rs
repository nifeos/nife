//! A symbolic link whose recorded size is one block or more is corrupt, since Linux stores a
//! target and its terminating zero in one block. Reading one must answer an error, never size an
//! allocation from the recorded size and abort. partsfoundry/rsext4 refuses such a size before it
//! allocates (`symlink:target_size`); this test holds the server path to that, over images that
//! `mkfs.ext4` makes and `debugfs` corrupts.
//!
//! The server itself never reads a target: `OPEN` answers `ELOOP` on a link before the volume is
//! asked for its bytes. The oracle's `Volume::read` reaches the target through `rsext4` and must
//! answer `EIO`.
//!
//! Name: provisional, minted 2026-11-28 (UTC) by milestone/190-ext4-server-write-half.

use std::path::Path;
use std::process::Command;

use ext4_oracle_manifest::volume;
use ext4_server::{BlockDevice, ErrorNumber, NodeKind, Server, Volume};
use moho_abi::file_system::directory::rights;
use moho_abi::block;
use moho_abi::file_system;
use file_system_contract::{error};

/// An image held in memory.
struct Memory(Vec<u8>);

impl BlockDevice for Memory {
    fn read_block(
        &mut self,
        index: u64,
        out: &mut [u8; block::BLOCK_BYTES],
    ) -> Result<(), ErrorNumber> {
        let at = index as usize * block::BLOCK_BYTES;
        let from = self
            .0
            .get(at..at + block::BLOCK_BYTES)
            .ok_or(ext4_server::INPUT_OUTPUT_ERROR)?;
        out.copy_from_slice(from);
        Ok(())
    }

    fn size_bytes(&self) -> u64 {
        self.0.len() as u64
    }
}

fn run(program: &str, arguments: &[&str]) {
    let status = Command::new(program)
        .args(arguments)
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(
        status.status.success(),
        "{program} {arguments:?}: {status:?}"
    );
}

/// An 8 MiB image of 4,096-byte blocks holding a fast link `/fast` (its target in the inode) and
/// a slow one `/slow` (its target in a block), each then given a recorded size of `size`, or left
/// as made when `size` is `None`.
fn image(directory: &Path, size: Option<u64>) -> Vec<u8> {
    let path = directory.join(format!("corrupt-link-{size:?}.img"));
    let path = path.to_str().unwrap();
    let slow_target = "t".repeat(100);
    run("mkfs.ext4", &["-q", "-F", "-b", "4096", path, "8M"]);
    let mut requests = vec![
        "symlink /fast target".to_string(),
        format!("symlink /slow {slow_target}"),
    ];
    if let Some(size) = size {
        requests.push(format!("sif /fast size {size}"));
        requests.push(format!("sif /slow size {size}"));
    }
    for request in requests {
        run("debugfs", &["-w", "-R", &request, path]);
    }
    let bytes = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    bytes
}

/// The control: the same links, uncorrupted, read back their targets through the same path.
#[test]
fn a_link_as_made_reads_its_target() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let mut v = volume::mount(Memory(image(directory, None))).expect("mount");
    let root = v.root();
    let slow_target = "t".repeat(100);
    for (name, target) in [
        (&b"fast"[..], &b"target"[..]),
        (b"slow", slow_target.as_bytes()),
    ] {
        let (node, _) = v.lookup(root, name).unwrap().expect("the link is listed");
        let mut out = vec![0u8; block::BLOCK_BYTES];
        assert_eq!(v.read(node, 0, &mut out), Ok(target.len()));
        assert_eq!(&out[..target.len()], target);
    }
}

#[test]
fn a_link_sized_one_block_or_more_reads_as_an_error() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
    // `debugfs` sets only the low size word of a link, so the sizes stay below 4 GiB; `rsext4`
    // compares the whole 64-bit size, so a larger one meets the same refusal.
    for size in [4096, 4097, 1 << 31, u64::from(u32::MAX)] {
        let mut v = volume::mount(Memory(image(directory, Some(size)))).expect("mount");
        let root = v.root();
        for name in [&b"fast"[..], b"slow"] {
            let (node, kind) = v.lookup(root, name).unwrap().expect("the link is listed");
            assert_eq!(kind, NodeKind::SymbolicLink);
            assert_eq!(v.status(node).unwrap().size_bytes, size);
            let mut out = vec![0u8; block::BLOCK_BYTES];
            assert_eq!(
                v.read(node, 0, &mut out),
                Err(ext4_server::INPUT_OUTPUT_ERROR),
                "size {size}, link {name:?}"
            );
        }
        // Through the contract, the link is refused before anything reads it.
        let mut server = Server::new(v);
        let mut window = vec![0u8; file_system::MAXIMUM_TRANSFER_BYTES];
        for name in [&b"fast"[..], b"slow"] {
            window[..name.len()].copy_from_slice(name);
            let w0 = file_system::request(
                file_system::Operation::OPEN,
                file_system::ROOT,
                name.len() as u64,
            )
            .expect("a request the contract packs");
            let (r0, _) = server.handle(0, w0, rights::READ, &mut window);
            assert_eq!(r0, ext4_server::TOO_MANY_SYMBOLIC_LINKS.word());
        }
    }
}
