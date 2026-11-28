//! Run the counter benchmark alone in a fresh process.
//!
//! ```sh
//! HOLOSOL_PAIRS=2000000 cargo test --locked --release -p solana-runtime --lib \
//!   measure_reference_count_window -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Each insertion adds a distinct payer/program pair. HOLOSOL_PAIRS_PER_SLOT
//! controls how often the workload forks and clears the per-slot program map.
//! A chain retains 32 ancestors before a second phase edits 32 competing
//! children. Timings include key generation, tree updates and commitment hashes.
use {
    super::{Pubkey, ReferenceCounts, WINDOW_SLOTS},
    std::{
        collections::VecDeque,
        hint::black_box,
        process::{Command, id},
        time::Instant,
    },
};

const EDITS_PER_SIBLING: usize = 1_000;
const PARENT_DEPTH: usize = 32;
const SIBLINGS: usize = 32;
const PROGRAMS: usize = 128;

// The first word permutes counter IDs bijectively to spread insertions and
// sibling edits across tree pages. Compute keys on demand, outside storage.
fn pair(index: usize) -> (Pubkey, Pubkey) {
    let mut value = (index as u64).wrapping_add(0x9e3779b97f4a7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^= value >> 31;
    let mut payer = [0u8; 32];
    payer[..8].copy_from_slice(&value.to_be_bytes());
    let mut program = [0xff; 32];
    program[..8].copy_from_slice(&((index % PROGRAMS) as u64).to_be_bytes());
    (
        Pubkey::new_from_array(payer),
        Pubkey::new_from_array(program),
    )
}

// POSIX ps reports current resident set in KiB on macOS and Linux, including
// allocator slack. Capture deltas from a warm baseline in this same process.
fn sample_memory(phase: &str) {
    let sample = Command::new("ps")
        .args(["-o", "rss=", "-p", &id().to_string()])
        .output()
        .expect("run ps for process RSS");
    assert!(sample.status.success());
    let rss_kib: u64 = std::str::from_utf8(&sample.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    #[cfg(target_os = "macos")]
    {
        let mut stats = std::mem::MaybeUninit::<libc::malloc_statistics_t>::uninit();
        // SAFETY: a null zone requests all macOS malloc zones. The OS writes
        // all fields to the supplied output structure before the call returns.
        let live = unsafe {
            libc::malloc_zone_statistics(std::ptr::null_mut(), stats.as_mut_ptr());
            stats.assume_init().size_in_use
        };
        println!("phase={phase} rss_kib={rss_kib} system_malloc_live_bytes={live}");
    }
    #[cfg(not(target_os = "macos"))]
    println!("phase={phase} rss_kib={rss_kib}");
}

#[test]
#[ignore = "measures time and resident memory on a dedicated process"]
fn measure_reference_count_window() {
    let pairs: usize = std::env::var("HOLOSOL_PAIRS")
        .unwrap_or_else(|_| "1000000".to_string())
        .parse()
        .unwrap();
    let pairs_per_slot: usize = std::env::var("HOLOSOL_PAIRS_PER_SLOT")
        .unwrap_or_else(|_| "1000".to_string())
        .parse()
        .unwrap();
    assert!(pairs_per_slot > 0);
    let slots = pairs.div_ceil(pairs_per_slot);
    assert!(pairs >= pairs_per_slot && slots + 1 < WINDOW_SLOTS as usize);
    let mut tip = Box::<ReferenceCounts>::default();
    let mut parents = VecDeque::with_capacity(PARENT_DEPTH);
    sample_memory("baseline");
    let build = Instant::now();
    let mut last_slot = 0;
    for first in (0..pairs).step_by(pairs_per_slot) {
        let slot = last_slot + 1;
        let mut child = tip.for_child(last_slot, slot).unwrap();
        for i in first..pairs.min(first + pairs_per_slot) {
            let (payer, program) = pair(i);
            child.add(&payer, &program, 1);
        }
        if parents.len() == PARENT_DEPTH {
            parents.pop_front();
        }
        parents.push_back(tip);
        tip = child;
        last_slot = slot;
    }
    let build_ms = build.elapsed().as_millis();
    assert_eq!(tip.slow.len(), pairs);
    sample_memory("retained_chain");
    drop(parents);
    sample_memory("tip_only");

    let fork = Instant::now();
    let mut siblings: Vec<_> = (0..SIBLINGS)
        .map(|_| tip.for_child(last_slot, last_slot + 1).unwrap())
        .collect();
    let fork_us = fork.elapsed().as_micros();
    sample_memory("shared_siblings");
    let edit = Instant::now();
    for (s, child) in siblings.iter_mut().enumerate() {
        for i in 0..EDITS_PER_SIBLING {
            let (payer, program) = pair((s * EDITS_PER_SIBLING + i) % pairs);
            child.add(&payer, &program, 1);
        }
    }
    let edit_ms = edit.elapsed().as_millis();
    sample_memory("edited_siblings");
    let (payer, program) = pair(0);
    assert_eq!(tip.get(&payer, &program).1, 1);
    assert_eq!(siblings[0].get(&payer, &program).1, 2);
    for sibling in &siblings {
        assert_eq!(sibling.slow.len(), pairs);
    }
    assert!(siblings[0].for_child(last_slot + 1, WINDOW_SLOTS).is_none());
    println!(
        "pairs={pairs} slots={slots} pairs_per_slot={pairs_per_slot} programs={PROGRAMS} \
         retained_parents={PARENT_DEPTH} build_ms={build_ms} \
         siblings={SIBLINGS} \
         fork_us={fork_us} edits_per_sibling={EDITS_PER_SIBLING} \
         edit_ms={edit_ms}"
    );
    black_box((&tip, &siblings));
}
