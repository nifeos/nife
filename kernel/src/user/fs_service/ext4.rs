//! The ext4 leg's own service, on its own disk (milestone 190 (ext4, read and write), its QEMU
//! leg): `ext4_server_program` on a drive Linux's `mkfs.ext4` made, and an
//! `fs_test_client` that runs the script the host put on it.
//!
//! This disk is attached only on a run that asks for it (`NIFE_EXT4_DISK`); the boot disks are
//! the program's too, through the ordinary file service.
//!
//! Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu, for the module and
//! the file.

use super::*;

/// What [`start_ext4`] hands back: the readiness endpoints, the endpoint the client reports on,
/// and the file endpoint [`stop_ext4`] sends the stop on.
///
/// `ready` carries two messages in sequence: the server's readiness word once the volume is
/// mounted, then, after the stop, whether the unmount left it clean.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub struct Ext4Run {
    pub blk_ready: RendezvousId,
    pub ready: RendezvousId,
    pub report: RendezvousId,
    file_ep: RendezvousId,
}

/// The mmio slot (PCI ordinal on x86_64) the ext4 disk arrives on: after the five fixtures, which
/// take 0 to 4.
pub(super) const EXT4_DISK_INDEX: usize = 5;

/// The bank of `FS_STACK_PHYS` and the mapping list this server takes: after the ordinary
/// service's and the crash test's two.
const EXT4_SLOT: usize = 3;

/// The `fs_test_client` role that runs the script: `fixtures/src/fs_test_client/ext4_workload.rs`.
const EXT4_WORKLOAD_ROLE: u64 = 15;

/// Is the ext4 leg's disk attached to this boot?
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn is_ext4_disk_present() -> bool {
    crate::virtual_io::find_block_device_n(EXT4_DISK_INDEX).is_some()
}

/// Wire the ext4 disk: a block server on it, the ext4 server program on that, and the workload
/// client on the server. `server_argument` is the server's first START argument, the test's
/// `file_system_fixture::ext4_leg::STOP_ON_SEND`, so that [`stop_ext4`] can stop it. `None` when
/// the disk is absent.
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn start_ext4(
    blk_image: &'static [u8],
    server_image: &'static [u8],
    client_image: &'static [u8],
    server_argument: u64,
) -> Option<Ext4Run> {
    let (blk_ep, blk_ready, blk_shared) = spawn_block_server(
        blk_image,
        crate::virtual_io::find_block_device_n(EXT4_DISK_INDEX)?,
    )?;
    let file_shared = file_channel();
    let file_ep = crate::sched::create_rendezvous();
    let ready = crate::sched::create_rendezvous();
    spawn_fs_server(
        server_image,
        FsServer {
            slot: EXT4_SLOT,
            blk_ep,
            blk_badge: 0,
            blk_shared,
            file_ep,
            file_shared,
            ready,
            budget_pages: EXT4_SERVER_BUDGET_PAGES,
            crash: (server_argument, 0, 0),
            // One client, on window 0.
            extra_windows: 0,
            clock_page: None,
        },
    );
    let report = crate::sched::create_rendezvous();
    spawn_fs_client(
        client_image,
        file_ep,
        file_shared,
        EXT4_WORKLOAD_ROLE,
        0,
        0,
        0,
        report,
        None,
    );
    Some(Ext4Run {
        blk_ready,
        ready,
        report,
        file_ep,
    })
}

/// Tell the server to unmount and exit: a message on its file endpoint that carries no Reply,
/// which no client of the contract can send, and which the server obeys only when [`start_ext4`]
/// passed it `STOP_ON_SEND`. Its answer arrives on [`Ext4Run::ready`].
///
/// Name: provisional, minted 2026-12-01 (UTC) by lane/190-ext4-server-qemu.
#[cfg_attr(not(any(test, feature = "system_tests")), allow(dead_code))]
pub fn stop_ext4(run: &Ext4Run) {
    crate::sched::ipc_send(run.file_ep, [0, 0, 0]);
}
