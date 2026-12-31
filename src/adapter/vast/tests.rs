use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::json;

use super::client::{Call, retry_after, threshold};
use super::memory::Memory;
use super::probe::missing_permission;
use super::{
    AdapterError, Block, Blocks, CALLS, EARNINGS_CALLS, Key, LISTING_CALLS, Others, PERMISSIONS,
    View, label, open, read_label,
};

use crate::machine::Gpu;
use crate::names::GpuId;
use crate::temp::TempDir;

const SECRET: &str = "invented-secret-0123456789";

#[test]
fn a_label_says_which_machine_and_whom_the_block_paused() {
    let nobody = BTreeSet::new();
    let some = BTreeSet::from([12, 345]);
    assert_eq!(label(7, &nobody), "hostmux-7");
    assert_eq!(label(7, &some), "hostmux-7-over-12-345");
    for paused in [nobody, some] {
        assert_eq!(read_label(7, Some(&label(7, &paused))), Some(paused));
    }
    for other in [
        None,
        Some(""),
        Some("hostmux"),
        Some("hostmux-70"),
        Some("hostmux-7-"),
        Some("hostmux-7-over-"),
        Some("hostmux-7-over-x"),
        Some("my hostmux-7"),
    ] {
        assert_eq!(read_label(7, other), None, "{other:?}");
    }
}

/// A look that takes long shows what was so as it began, and one alone can be
/// wrong.
#[test]
fn two_looks_that_began_late_enough_prove_a_block() {
    let seconds = Duration::from_secs;
    let instance = r#"{"id": 9, "machine_id": 7, "label": "hostmux-7", "actual_status": "running",
        "cur_state": "running", "intended_status": "running", "num_gpus": 1}"#;
    let look = |begun| {
        let block = serde_json::from_str(instance).expect("an instance");
        View {
            begun,
            own: Blocks {
                blocks: [(9, block)].into(),
                ..Blocks::default()
            },
            contracts: Vec::new(),
        }
    };
    let mut memory = Memory::new(None, 7);
    memory
        .asks(&Blocks::default(), true, false, seconds(12), seconds(0))
        .expect("no file to write");
    memory.answered(Some((9, 1)), seconds(0));
    for (begun, is_proved) in [(10, false), (11, false), (12, false), (13, true)] {
        memory.take_in(&look(seconds(begun)), seconds(12), seconds(14));
        assert_eq!(memory.is_proved(9), is_proved, "{begun}");
    }
}

/// A machine with two GPUs, and a look at it with these blocks, each of one GPU,
/// and these renters who stopped, by their number and their GPU's.
fn two_gpus() -> (Memory, [GpuId; 2]) {
    let gpus = ["GPU-0", "GPU-1"].map(|id| GpuId::try_from(id.to_owned()).expect("an identifier"));
    let mut memory = Memory::new(None, 7);
    memory.gpus = (0..)
        .zip(&gpus)
        .map(|(index, id)| Gpu {
            id: id.clone(),
            index,
            name: String::new(),
        })
        .collect();
    (memory, gpus)
}

fn look_at(begun: u64, blocks: &[u64], stopped: &[(u64, u32)]) -> View {
    let block = |id: &u64| {
        let row = json!({"id": id, "machine_id": 7, "label": "hostmux-7", "num_gpus": 1,
            "cur_state": "running", "intended_status": "running"});
        (*id, serde_json::from_value(row).expect("an instance"))
    };
    let renter = |(id, slot): &(u64, u32)| {
        let row = json!({"contract_id": id, "rental_type": "interruptible", "state": "stopped",
            "num_gpus": 1, "gpu_slots": [slot]});
        serde_json::from_value(row).expect("a contract")
    };
    View {
        begun: Duration::from_secs(begun),
        own: Blocks {
            blocks: blocks.iter().map(block).collect(),
            ..Blocks::default()
        },
        contracts: stopped.iter().map(renter).collect(),
    }
}

const SETTLE: Duration = Duration::from_secs(12);

fn take_in(memory: &mut Memory, view: &View) {
    memory.take_in(view, SETTLE, view.begun);
}

/// What the blocks have between them counts once two looks agree on it, and not
/// against what Docker shows.
#[test]
fn two_looks_say_what_the_blocks_cover_unless_docker_says_otherwise() {
    let (mut memory, [first, second]) = two_gpus();
    for begun in [0, 12, 13] {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
    }
    assert!(memory.is_proved(9));
    let own = look_at(13, &[9], &[]).own;
    let renters = BTreeSet::from([second.clone()]);
    assert!(memory.fills(&own, Some(&renters)), "one look");
    assert_eq!(memory.covered(&own), [].into());
    assert!(!memory.fills(&own, Some(&renters)));
    assert_eq!(memory.covered(&own), [first].into());
    memory.see_containers(&own, &[(9, &renters)].into());
    assert_eq!(memory.covered(&own), renters);
}

/// Two were asked for and got no answer, and one shows. It may be either, so only
/// what holds for both is known of it.
#[test]
fn a_block_that_may_be_of_two_requests_has_what_both_say() {
    let (mut memory, [first, _]) = two_gpus();
    for begun in [0, 12, 13] {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
    }
    let own = look_at(13, &[9], &[]).own;
    let gpus = BTreeSet::from([first]);
    memory.see_containers(&own, &[(9, &gpus)].into());
    // Of the first, the GPU is another block's. Of the second nothing is known.
    for own in [own, Blocks::default()] {
        let asked = memory.asks(&own, true, false, SETTLE, Duration::from_secs(14));
        asked.expect("no file to write");
        memory.unanswered(Duration::from_secs(14));
    }
    let view = look_at(30, &[9, 10], &[(5, 1)]);
    take_in(&mut memory, &view);
    let keep = Block {
        held: gpus,
        ..Block::default()
    };
    let found = memory.judge(&view, SETTLE, &keep, false);
    assert!(found.doomed.is_empty() && found.doubt.is_some());
}

/// A renter whom the block paused is left out of two lists. That does not prove
/// it, and once they come back it is proved no more.
#[test]
fn a_renter_who_is_missing_from_the_list_is_remembered() {
    let (mut memory, _) = two_gpus();
    let mut before = look_at(0, &[], &[(5, 1)]);
    before.contracts[0].state = Some("running".to_owned());
    take_in(&mut memory, &before);
    let asked = memory.asks(&before.own, true, false, SETTLE, Duration::ZERO);
    asked.expect("no file to write");
    memory.answered(Some((9, 1)), Duration::ZERO);
    let gone: &[(u64, u32)] = &[];
    for (begun, stopped, is_proved) in [
        (12, &[(5, 1)][..], false),
        (13, gone, false),
        (14, gone, false),
        // They may have left. Nobody can tell.
        (26, gone, false),
        (27, gone, true),
        (28, &[(5, 1)][..], false),
    ] {
        take_in(&mut memory, &look_at(begun, &[9], stopped));
        assert_eq!(memory.is_proved(9), is_proved, "{begun}");
    }
}

/// A block that Vast was told to destroy and keeps has to be proved again. Whoever
/// stopped while it was proved was not its doing.
#[test]
fn a_block_that_is_to_go_and_stays_is_proved_again() {
    let (mut memory, [first, _]) = two_gpus();
    for begun in [0, 12, 13] {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
    }
    take_in(&mut memory, &look_at(20, &[9], &[(5, 1)]));
    memory.condemn(&[9].into(), Duration::from_secs(20));
    assert!(!memory.is_proved(9));
    let view = look_at(32, &[9], &[(5, 1)]);
    take_in(&mut memory, &view);
    let keep = Block {
        held: [first].into(),
        ..Block::default()
    };
    let found = memory.judge(&view, SETTLE, &keep, false);
    assert!(found.doubt.is_none() && found.doomed.is_empty());
    take_in(&mut memory, &look_at(33, &[9], &[(5, 1)]));
    assert!(memory.is_proved(9));
    // Once it is gone, Vast may resume whoever stands still.
    memory.destroyed(&[9].into(), Duration::from_secs(40));
    assert_eq!(memory.ready(SETTLE), Duration::from_secs(52));
}

/// Its container runs here, so it has its GPU although Vast never lists it. It is
/// not given up either, however long that lasts.
#[test]
fn a_block_that_runs_here_and_is_not_listed_has_its_gpu() {
    let (mut memory, [first, _]) = two_gpus();
    let nothing = look_at(0, &[], &[]);
    take_in(&mut memory, &nothing);
    let asked = memory.asks(&nothing.own, true, false, SETTLE, Duration::ZERO);
    asked.expect("no file to write");
    memory.answered(Some((9, 1)), Duration::ZERO);
    let gpus = BTreeSet::from([first]);
    memory.see_containers(&nothing.own, &[(9, &gpus)].into());
    for begun in 0..60 {
        take_in(&mut memory, &look_at(20 * begun, &[], &[]));
    }
    assert_eq!(memory.taken(&nothing.own), gpus);
    assert_eq!(memory.hidden_gpus(), 1);
}

/// One that Vast never lists is given up after five minutes and ten lists. A
/// renter it may have paused is named, since nothing else is done for them.
#[test]
fn a_block_that_is_never_listed_is_given_up_and_names_whom_it_may_have_paused() {
    for (stopped, step, is_kept) in [
        (&[(5, 1)][..], 20, false),
        (&[][..], 20, false),
        // Minutes with few lists show little.
        (&[][..], 120, true),
    ] {
        let (mut memory, _) = two_gpus();
        let mut before = look_at(0, &[], &[(5, 1)]);
        before.contracts[0].state = Some("running".to_owned());
        take_in(&mut memory, &before);
        let asked = memory.asks(&before.own, true, false, SETTLE, Duration::ZERO);
        asked.expect("no file to write");
        memory.answered(Some((9, 1)), Duration::ZERO);
        let looks = if is_kept { 9 } else { 60 };
        for look in 1..=looks {
            take_in(&mut memory, &look_at(step * look, &[], stopped));
            let is_known = memory.known.contains_key(&9);
            assert_eq!(is_known, is_kept || step * look < 300, "{look}");
        }
        assert_eq!(memory.notices.is_empty(), is_kept);
        let is_named = memory.notices.iter().any(|it| it.contains("ontract 5 "));
        assert_eq!(is_named, !stopped.is_empty());
    }
}

/// The bid that a block landed on had stopped before the next block, but only
/// because of the first. Once that has gone, the next one answers for them,
/// however the first went, and also in the next process.
#[test]
fn what_one_block_excuses_ends_with_it() {
    for (is_destroyed, restarts) in [(true, false), (false, false), (true, true)] {
        let directory = TempDir::new();
        let file = directory.path().join("proofs.json");
        let mut memory = Memory::new(Some(file.clone()), 7);
        let mut before = look_at(0, &[], &[(5, 1)]);
        before.contracts[0].state = Some("running".to_owned());
        take_in(&mut memory, &before);
        let ask = |memory: &mut Memory, at: u64, blocks: &[u64], number| {
            let own = look_at(at, blocks, &[]).own;
            let at = Duration::from_secs(at);
            let asked = memory.asks(&own, true, false, SETTLE, at);
            asked.expect("a file");
            memory.answered(Some((number, 1)), at);
        };
        ask(&mut memory, 0, &[], 9);
        take_in(&mut memory, &look_at(14, &[9], &[(5, 1)]));
        ask(&mut memory, 30, &[9], 10);
        // As long as the first stands, nothing is held against the second.
        for begun in [42, 43] {
            take_in(&mut memory, &look_at(begun, &[9, 10], &[(5, 1)]));
        }
        assert!(memory.is_proved(10) && !memory.is_proved(9));
        if is_destroyed {
            memory.destroyed(&[9].into(), Duration::from_secs(50));
        }
        if restarts {
            memory = Memory::new(Some(file.clone()), 7);
            let view = look_at(50, &[10], &[(5, 1)]);
            take_in(&mut memory, &view);
            memory.see_containers(&view.own, &[].into());
        }
        let judged = |memory: &mut Memory, begun: u64| {
            let view = look_at(begun, &[10], &[(5, 1)]);
            take_in(memory, &view);
            memory.judge(&view, SETTLE, &Block::default(), false)
        };
        // Vast may still resume them.
        let found = judged(&mut memory, 51);
        assert!(found.doomed.is_empty() || restarts);
        assert!(found.settles.is_some() || restarts || !is_destroyed);
        let what = format!("destroyed {is_destroyed}, restarts {restarts}");
        assert_eq!(judged(&mut memory, 63).doomed, [10].into(), "{what}");
        fs::remove_file(&file).expect("it was there");
    }
}

/// A block that went may have been what a renter waited for, and Vast needs a while
/// to resume them. Until then nothing is proved of the block that is left.
#[test]
fn a_block_is_not_proved_while_a_renter_may_yet_be_resumed() {
    let (mut memory, _) = two_gpus();
    let mut before = look_at(0, &[], &[(5, 1)]);
    before.contracts[0].state = Some("running".to_owned());
    take_in(&mut memory, &before);
    for (at, id, others) in [(1, 9, &[][..]), (2, 10, &[9][..])] {
        let at = Duration::from_secs(at);
        let own = look_at(0, others, &[]).own;
        let asked = memory.asks(&own, true, false, SETTLE, at);
        asked.expect("no file to write");
        memory.answered(Some((id, 1)), at);
    }
    take_in(&mut memory, &look_at(14, &[9, 10], &[(5, 1)]));
    memory.destroyed(&[9].into(), Duration::from_secs(15));
    for begun in [16, 17, 26] {
        let view = look_at(begun, &[10], &[(5, 1)]);
        take_in(&mut memory, &view);
        assert!(!memory.is_proved(10), "{begun}");
        let found = memory.judge(&view, SETTLE, &Block::default(), false);
        assert!(
            found.doomed.is_empty() && found.settles.is_some(),
            "{begun}"
        );
    }
    let view = look_at(27, &[10], &[(5, 1)]);
    take_in(&mut memory, &view);
    let found = memory.judge(&view, SETTLE, &Block::default(), false);
    assert_eq!(found.doomed, [10].into());
}

/// A block that Docker shows on another GPU is in no renter's way, so it excuses no
/// other block. If that was known before the next one was made, they stopped by
/// themselves, and if it shows only later, the next one may be the reason.
#[test]
fn a_block_on_another_gpu_accounts_for_nobody() {
    for is_known_before in [true, false] {
        let (mut memory, [first, _]) = two_gpus();
        let mut before = look_at(0, &[], &[(5, 1)]);
        before.contracts[0].state = Some("running".to_owned());
        take_in(&mut memory, &before);
        let ask = |memory: &mut Memory, at: u64, blocks: &[u64], number| {
            let own = look_at(at, blocks, &[]).own;
            let at = Duration::from_secs(at);
            let asked = memory.asks(&own, true, false, SETTLE, at);
            asked.expect("no file to write");
            memory.answered(Some((number, 1)), at);
        };
        ask(&mut memory, 0, &[], 9);
        let view = look_at(14, &[9], &[(5, 1)]);
        take_in(&mut memory, &view);
        let on_first = BTreeSet::from([first]);
        if is_known_before {
            memory.see_containers(&view.own, &[(9, &on_first)].into());
        }
        ask(&mut memory, 30, &[9], 10);
        memory.see_containers(&view.own, &[(9, &on_first)].into());
        let view = look_at(42, &[9, 10], &[(5, 1)]);
        take_in(&mut memory, &view);
        let doomed = memory.judge(&view, SETTLE, &Block::default(), false).doomed;
        assert_eq!(doomed.contains(&10), !is_known_before, "{doomed:?}");
        assert!(!doomed.contains(&9));
    }
}

/// Another renter has the GPU of one who stopped. The block that is made then is
/// held to it once that renter has left, and Vast has had the time to resume them.
#[test]
fn what_another_renter_excuses_ends_when_they_leave() {
    let (mut memory, _) = two_gpus();
    let both = |begun: u64, blocks: &[u64]| {
        let mut view = look_at(begun, blocks, &[(5, 1), (6, 1)]);
        view.contracts[1].state = Some("running".to_owned());
        view
    };
    for begun in [0, 13] {
        take_in(&mut memory, &both(begun, &[]));
    }
    let at = Duration::from_secs(14);
    let asked = memory.asks(&both(13, &[]).own, true, false, SETTLE, at);
    asked.expect("no file to write");
    memory.answered(Some((9, 1)), at);
    for begun in [27, 28] {
        take_in(&mut memory, &both(begun, &[9]));
    }
    assert!(memory.is_proved(9));
    for (begun, is_doomed) in [(40, false), (51, false), (52, true)] {
        let view = look_at(begun, &[9], &[(5, 1)]);
        take_in(&mut memory, &view);
        let found = memory.judge(&view, SETTLE, &Block::default(), false);
        assert_eq!(!found.doomed.is_empty(), is_doomed, "{begun}");
    }
}

fn runs(mut view: View, renters: &[u64]) -> View {
    let mut contracts = view.contracts.iter_mut();
    for contract in contracts.by_ref().filter(|it| renters.contains(&it.id)) {
        contract.state = Some("running".to_owned());
    }
    view
}

fn ask(memory: &mut Memory, at: u64, blocks: &[u64]) {
    let own = look_at(at, blocks, &[]).own;
    let asked = memory.asks(&own, true, false, SETTLE, Duration::from_secs(at));
    asked.expect("the file, if there is one, can be written");
}

fn doomed(memory: &Memory, view: &View) -> BTreeSet<u64> {
    memory.judge(view, SETTLE, &Block::default(), false).doomed
}

/// A renter whom one block excused has run since. If they stop again, that is no
/// excuse for the other block any more.
#[test]
fn an_excuse_ends_when_the_renter_runs() {
    let (mut memory, _) = two_gpus();
    take_in(&mut memory, &runs(look_at(0, &[], &[(5, 1)]), &[5]));
    for (at, id, others) in [(0, 9, &[][..]), (30, 10, &[9][..])] {
        take_in(&mut memory, &look_at(at + 1, others, &[(5, 1)]));
        ask(&mut memory, at + 1, others);
        memory.answered(Some((id, 1)), Duration::from_secs(at + 1));
    }
    let view = look_at(40, &[9, 10], &[(5, 1)]);
    take_in(&mut memory, &view);
    assert!(!doomed(&memory, &view).contains(&10));
    take_in(&mut memory, &runs(look_at(41, &[9, 10], &[(5, 1)]), &[5]));
    let view = look_at(46, &[9, 10], &[(5, 1)]);
    take_in(&mut memory, &view);
    assert!(doomed(&memory, &view).contains(&10));
}

/// Two requests got no answer, and one block shows. A renter is excused only by
/// what stood in their way at both.
#[test]
fn what_excuses_a_renter_at_one_request_alone_is_no_excuse() {
    for (first, is_excused) in [("the same", true), ("another", false), ("nobody", false)] {
        let (mut memory, _) = two_gpus();
        let renters = [(5, 1), (6, 1), (7, 1)];
        let look = |begun, blocks: &[u64], running: &[u64]| {
            let mut view = runs(look_at(begun, blocks, &renters), running);
            view.contracts.retain(|it| it.id == 5 || it.is_running());
            view
        };
        let before: &[u64] = match first {
            "the same" => &[7],
            "another" => &[6],
            _ => &[5],
        };
        for begun in [0, 13] {
            take_in(&mut memory, &look(begun, &[], before));
        }
        ask(&mut memory, 14, &[]);
        memory.unanswered(Duration::from_secs(14));
        for begun in [15, 30] {
            take_in(&mut memory, &look(begun, &[], &[7]));
        }
        ask(&mut memory, 31, &[]);
        memory.unanswered(Duration::from_secs(31));
        let view = look(45, &[9], &[7]);
        take_in(&mut memory, &view);
        assert_eq!(doomed(&memory, &view).is_empty(), is_excused, "{first}");
    }
}

/// The block of a request that got no answer is listed after more than a minute,
/// while the next request has no answer either. It paused the renter whom that one
/// found stopped, and is judged without what is known of that one.
#[test]
fn a_block_that_is_listed_late_does_not_take_the_evidence_of_a_later_request() {
    for (is_late, restarts) in [(true, false), (true, true), (false, false)] {
        let directory = TempDir::new();
        let file = directory.path().join("proofs.json");
        let mut memory = Memory::new(Some(file.clone()), 7);
        take_in(&mut memory, &runs(look_at(0, &[], &[(5, 1)]), &[5]));
        if is_late {
            ask(&mut memory, 0, &[]);
            memory.unanswered(Duration::ZERO);
        }
        for begun in [14, 61] {
            take_in(&mut memory, &look_at(begun, &[], &[(5, 1)]));
        }
        ask(&mut memory, 62, &[]);
        memory.unanswered(Duration::from_secs(62));
        take_in(&mut memory, &look_at(63, &[], &[(5, 1)]));
        if restarts {
            memory.answered(None, Duration::from_secs(63));
            ask(&mut memory, 64, &[]);
            take_in(&mut memory, &look_at(65, &[], &[(5, 1)]));
            memory = Memory::new(Some(file.clone()), 7);
        }
        let view = look_at(75, &[9], &[(5, 1)]);
        take_in(&mut memory, &view);
        let expected: &[u64] = if is_late { &[9] } else { &[] };
        let found = doomed(&memory, &view);
        assert!(
            found.iter().eq(expected),
            "{is_late}, {restarts}: {found:?}"
        );
        // The later request may still come to something.
        assert_eq!(memory.is_unanswered(), is_late && !restarts);
        fs::remove_file(&file).expect("it was there");
    }
}

/// A block that was given up is listed after all, while a request has no answer.
#[test]
fn a_block_that_was_given_up_does_not_take_the_evidence_of_a_later_request() {
    let (mut memory, _) = two_gpus();
    take_in(&mut memory, &runs(look_at(0, &[], &[(5, 1)]), &[5]));
    ask(&mut memory, 0, &[]);
    memory.answered(Some((9, 1)), Duration::ZERO);
    for look in 1..=16 {
        take_in(&mut memory, &look_at(20 * look, &[], &[(5, 1)]));
    }
    assert!(!memory.known.contains_key(&9));
    ask(&mut memory, 321, &[]);
    memory.unanswered(Duration::from_secs(321));
    let view = look_at(340, &[9], &[(5, 1)]);
    take_in(&mut memory, &view);
    assert_eq!(doomed(&memory, &view), [9].into());
}

/// A new start with a proof that excuses a renter behind someone else, or behind a
/// block that is itself held to them. The proof stands for as long as that one
/// does, although one look misses it, and also with a file of an earlier build,
/// which does not say who it was.
#[test]
fn a_new_start_ends_no_proof_and_forgets_nobody() {
    for reason in ["a renter", "a block"] {
        for file_is_old in [false, true] {
            for missed in ["nothing", "the reason", "the renter"] {
                let directory = TempDir::new();
                let file = directory.path().join("proofs.json");
                let kept = match (reason, file_is_old) {
                    ("a renter", false) => r#""proved":{"10":[5]},"behind":{"10":{"5":[6]}}"#,
                    ("a renter", true) => r#""proved":{"10":[5]}"#,
                    (_, false) => {
                        r#""proved":{"10":[5]},"behind":{"10":{"5":[9]}},
                        "asked":{"stopped":[],"running":[5]}"#
                    }
                    _ => r#""proved":{"10":[5]},"asked":{"stopped":[],"running":[5]}"#,
                };
                fs::write(&file, format!(r#"{{"format":1,"machine":7,{kept}}}"#)).expect("a file");
                let (gpus, _) = two_gpus();
                let mut memory = Memory::new(Some(file.clone()), 7);
                memory.gpus = gpus.gpus;
                let look = |begun, has_reason: bool, has_renter: bool| {
                    let blocks: &[u64] = match has_reason && reason == "a block" {
                        true => &[9, 10],
                        false => &[10],
                    };
                    let mut view = runs(look_at(begun, blocks, &[(5, 1), (6, 1)]), &[6]);
                    view.contracts.retain(|it| match it.id {
                        5 => has_renter,
                        _ => has_reason && reason == "a renter",
                    });
                    view
                };
                let what = format!("{reason}, old {file_is_old}, missed {missed}");
                let first = look(0, missed != "the reason", missed != "the renter");
                take_in(&mut memory, &first);
                assert!(memory.is_proved(10), "the first look: {what}");
                memory.see_containers(&first.own, &[].into());
                for begun in [2, 7, 12, 30] {
                    take_in(&mut memory, &look(begun, true, true));
                    assert!(memory.is_proved(10), "{begun}: {what}");
                }
                // It is held to them once nothing else is in their way.
                take_in(&mut memory, &look(40, false, true));
                let view = look(53, false, true);
                take_in(&mut memory, &view);
                assert!(!memory.is_proved(10), "{what}");
                assert!(doomed(&memory, &view).contains(&10), "{what}");
                fs::remove_file(&file).expect("it was there");
            }
        }
    }
}

/// Whoever was in a renter's way left while no process ran. Vast needs a while to
/// resume them, and until then the proof stands. If they do not run by then, it ends.
#[test]
fn a_reason_that_went_while_no_process_ran_leaves_vast_the_time_to_resume() {
    for is_resumed in [true, false] {
        let directory = TempDir::new();
        let file = directory.path().join("proofs.json");
        let mut memory = Memory::new(Some(file.clone()), 7);
        let both = |begun, blocks: &[u64]| runs(look_at(begun, blocks, &[(5, 1), (6, 1)]), &[6]);
        for begun in [0, 13] {
            take_in(&mut memory, &both(begun, &[]));
        }
        ask(&mut memory, 14, &[]);
        memory.answered(Some((9, 1)), Duration::from_secs(14));
        for begun in [27, 28] {
            take_in(&mut memory, &both(begun, &[9]));
        }
        assert!(memory.is_proved(9));
        // It says so once more after a start, and the start after that reads it.
        memory = Memory::new(Some(file.clone()), 7);
        take_in(&mut memory, &both(29, &[9]));
        ask(&mut memory, 30, &[9]);
        memory = Memory::new(Some(file.clone()), 7);
        for begun in [30, 35, 41] {
            let view = look_at(begun, &[9], &[(5, 1)]);
            take_in(&mut memory, &view);
            memory.see_containers(&view.own, &[].into());
            assert!(memory.is_proved(9), "{begun}");
        }
        let last = look_at(43, &[9], &[(5, 1)]);
        let last = if is_resumed { runs(last, &[5]) } else { last };
        take_in(&mut memory, &last);
        assert_eq!(memory.is_proved(9), is_resumed);
        fs::remove_file(&file).expect("it was there");
    }
}

/// After a new start Docker shows that the block is on no GPU of a renter's who
/// comes back. Before that was read, no proof ends.
#[test]
fn no_proof_ends_before_docker_was_read() {
    for is_elsewhere in [true, false] {
        let directory = TempDir::new();
        let file = directory.path().join("proofs.json");
        let text = r#"{"format":1,"machine":7,"proved":{"10":[5]},"asked":null}"#;
        fs::write(&file, text).expect("a file");
        let (gpus, [first, second]) = two_gpus();
        let mut memory = Memory::new(Some(file.clone()), 7);
        memory.gpus = gpus.gpus;
        let view = look_at(0, &[10], &[(5, 1)]);
        take_in(&mut memory, &view);
        assert!(memory.is_proved(10));
        let shown = BTreeSet::from([if is_elsewhere { first } else { second }]);
        memory.see_containers(&view.own, &[(10, &shown)].into());
        take_in(&mut memory, &look_at(1, &[10], &[(5, 1)]));
        assert_eq!(memory.is_proved(10), is_elsewhere);
        fs::remove_file(&file).expect("it was there");
    }
}

/// A renter stood still for 12 s with nobody on their GPU and no block here. They
/// stopped by themselves, and no block has to answer for them once someone else
/// who took their GPU has left. Whatever could have been in their way, or one odd
/// look, and it is not known.
#[test]
fn a_renter_who_stood_still_on_an_idle_gpu_stopped_by_themselves() {
    for (what, is_free) in [
        ("idle", true),
        ("too short", false),
        ("a block", false),
        ("another instance", false),
        ("another renter", false),
        ("a state that is not known", false),
        ("ran in between", false),
        ("left out as the block is made", false),
        ("nobody looked", false),
        ("nobody looked for long after it", false),
    ] {
        let (mut memory, _) = two_gpus();
        let look = |begun, blocks: &[u64], has_other: bool| {
            let mut view = runs(look_at(begun, blocks, &[(5, 1), (6, 1)]), &[6]);
            view.contracts.retain(|it| it.id == 5 || has_other);
            view
        };
        let looks: &[u64] = match what {
            "too short" => &[0, 7, 11],
            "nobody looked" => &[0, 14],
            _ => &[0, 7, 14],
        };
        for &begun in looks {
            let mut view = look(begun, &[], what == "another renter");
            match what {
                "a block" => view.own.blocks = look_at(0, &[8], &[]).own.blocks,
                "another instance" => view.own.others = look_at(0, &[8], &[]).own.blocks,
                "a state that is not known" => view.contracts[0].state = Some("new".to_owned()),
                _ => {}
            }
            take_in(&mut memory, &view);
        }
        if what == "a block" {
            memory.destroyed(&[8].into(), Duration::from_secs(14));
        }
        if what == "ran in between" {
            take_in(&mut memory, &runs(look(15, &[], false), &[5]));
        }
        // Someone else takes the GPU, and a block is made on the other one.
        let at = if what.ends_with("after it") { 80 } else { 16 };
        for begun in [at, at + 24] {
            take_in(&mut memory, &look(begun, &[], true));
        }
        if what.starts_with("left out") {
            let mut view = look(at + 25, &[], true);
            view.contracts.retain(|it| it.id != 5);
            take_in(&mut memory, &view);
        }
        ask(&mut memory, at + 25, &[]);
        memory.answered(Some((9, 1)), Duration::from_secs(at + 25));
        for begun in [at + 38, at + 39] {
            take_in(&mut memory, &look(begun, &[9], true));
        }
        assert!(memory.is_proved(9), "{what}");
        take_in(&mut memory, &look(at + 44, &[9], false));
        let view = look(at + 57, &[9], false);
        take_in(&mut memory, &view);
        assert_eq!(memory.is_proved(9), is_free, "{what}");
        assert_eq!(doomed(&memory, &view).is_empty(), is_free, "{what}");
    }
}

/// A request that is refused, or that is answered, says nothing of the one before
/// it that got no answer. That one may still be listed.
#[test]
fn an_answer_is_of_its_own_request_alone() {
    for answer in [None, Some((9, 1))] {
        let (mut memory, _) = two_gpus();
        let nothing = look_at(0, &[], &[]);
        take_in(&mut memory, &nothing);
        for at in [0, 15] {
            let at = Duration::from_secs(at);
            let asked = memory.asks(&nothing.own, true, false, SETTLE, at);
            asked.expect("no file to write");
            match at.is_zero() {
                true => memory.unanswered(at),
                false => memory.answered(answer, at),
            }
        }
        assert!(memory.is_unanswered(), "{answer:?}");
        let blocks: Vec<u64> = answer.iter().map(|(id, _)| *id).collect();
        let view = look_at(30, &blocks, &[]);
        take_in(&mut memory, &view);
        let found = memory.judge(&view, SETTLE, &Block::default(), false);
        assert!(found.doubt.is_some(), "{answer:?}");
        // Its time counts from its own request.
        take_in(&mut memory, &look_at(60, &blocks, &[]));
        assert!(!memory.is_unanswered(), "{answer:?}");
    }
}

/// A renter whom a block paused runs again once it is gone, and one list leaves
/// them out in between.
#[test]
fn a_list_that_leaves_a_renter_out_does_not_end_the_caution() {
    // One list, or some of them for a while.
    for missing in [&[2][..], &[2, 14, 30]] {
        let (mut memory, _) = two_gpus();
        take_in(&mut memory, &look_at(0, &[], &[(5, 1)]));
        memory.suspect(&[5].into(), Duration::from_secs(1));
        for begun in missing {
            take_in(&mut memory, &look_at(*begun, &[], &[]));
        }
        let mut back = look_at(31, &[], &[(5, 1)]);
        back.contracts[0].state = Some("running".to_owned());
        take_in(&mut memory, &back);
        assert!(memory.wronged.is_some(), "{missing:?}");
    }
}

/// A renter who ran is left out of every list from before a block is asked for
/// until it is proved. One who had stopped and is left out may run by then. After
/// ten minutes they are taken to have left.
#[test]
fn a_renter_who_is_missing_as_a_block_is_made_is_remembered() {
    for (ran, gap, is_remembered) in [(true, 60, true), (false, 20, true), (true, 700, false)] {
        let (mut memory, _) = two_gpus();
        let mut before = look_at(0, &[], &[(5, 1)]);
        if ran {
            before.contracts[0].state = Some("running".to_owned());
        }
        take_in(&mut memory, &before);
        let own = look_at(gap, &[], &[]);
        take_in(&mut memory, &own);
        let at = Duration::from_secs(gap);
        let asked = memory.asks(&own.own, true, false, SETTLE, at);
        asked.expect("no file to write");
        memory.answered(Some((9, 1)), at);
        for begun in [40, 41] {
            take_in(&mut memory, &look_at(gap + begun, &[9], &[]));
        }
        assert!(memory.is_proved(9), "nobody shows");
        take_in(&mut memory, &look_at(gap + 50, &[9], &[(5, 1)]));
        assert_eq!(!memory.is_proved(9), is_remembered, "ran {ran}, {gap}");
    }
}

/// What the file says of GPUs is of an earlier time, and what Docker shows of a
/// block comes before what was so when it was made.
#[test]
fn a_block_has_the_gpus_that_docker_shows() {
    let (mut memory, [first, second]) = two_gpus();
    for begun in [0, 12, 13] {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
    }
    let own = look_at(13, &[9], &[]).own;
    let [on_first, on_second] = [&first, &second].map(|gpu| BTreeSet::from([gpu.clone()]));
    memory.see_containers(&own, &[(9, &on_first)].into());
    let asked = memory.asks(&own, true, false, SETTLE, Duration::from_secs(14));
    asked.expect("no file to write");
    memory.answered(Some((10, 1)), Duration::from_secs(14));
    // The first block had this GPU then. It went, and the second one shows on it.
    let view = look_at(30, &[10], &[(5, 0), (6, 1)]);
    take_in(&mut memory, &view);
    let keep = Block {
        held: on_first.clone(),
        ..Block::default()
    };
    let doomed = |memory: &Memory| memory.judge(&view, SETTLE, &keep, false).doomed;
    assert_eq!(doomed(&memory), [10].into(), "it is surely not on it");
    memory.see_containers(&view.own, &[(10, &on_first)].into());
    assert_eq!(doomed(&memory), [].into());
    memory.see_containers(&view.own, &[(10, &on_second)].into());
    assert_eq!(doomed(&memory), [10].into());

    // Nobody writes such a file, and nobody believes it.
    let directory = TempDir::new();
    let file = directory.path().join("proofs.json");
    let text = r#"{"format": 1, "machine": 7, "proved": {}, "asked":
        {"stopped": [], "running": [5], "covered": ["GPU-0"]}}"#;
    fs::write(&file, text).expect("a file");
    let (gpus, _) = two_gpus();
    let mut memory = Memory::new(Some(file.clone()), 7);
    memory.gpus = gpus.gpus;
    take_in(&mut memory, &view);
    assert!(memory.notices.is_empty(), "{:?}", memory.notices);
    assert_eq!(doomed(&memory), [].into());
    fs::remove_file(file).expect("it was there");
}

/// A block that is not listed and whose container runs here has as many GPUs as it
/// was asked for with, whatever Docker says of them.
#[test]
fn a_gpu_that_a_hidden_block_has_is_not_open() {
    let (mut memory, [first, _]) = two_gpus();
    let nothing = look_at(0, &[], &[]);
    take_in(&mut memory, &nothing);
    let about = serde_json::from_value(json!({"id": 7, "num_gpus": 2, "listed": true}));
    let about = about.expect("a machine");
    let held = BTreeSet::from([first]);
    assert_eq!(open(&memory, &nothing, &about, &held), Some(2));
    let asked = memory.asks(&nothing.own, true, false, SETTLE, Duration::ZERO);
    asked.expect("no file to write");
    memory.answered(Some((9, 2)), Duration::ZERO);
    memory.see_containers(&nothing.own, &[(9, &BTreeSet::new())].into());
    assert_eq!(open(&memory, &nothing, &about, &held), Some(0));
}

/// Vast may be about to resume a renter who stopped just now. So a block made then
/// has to answer for them, and one that is made later does not.
#[test]
fn who_stopped_just_now_does_not_count_as_stopped_before_a_block() {
    for (made, is_proved) in [(11, false), (12, true)] {
        let (mut memory, _) = two_gpus();
        let before = look_at(0, &[], &[(5, 1)]);
        take_in(&mut memory, &before);
        let made = Duration::from_secs(made);
        let asked = memory.asks(&before.own, true, false, SETTLE, made);
        asked.expect("no file to write");
        memory.answered(Some((9, 1)), made);
        for begun in [30, 31] {
            take_in(&mut memory, &look_at(begun, &[9], &[(5, 1)]));
        }
        assert_eq!(memory.is_proved(9), is_proved, "{made:?}");
    }
}

/// It has no GPU any more, whichever it had, and keeps its disk.
#[test]
fn a_block_that_stopped_goes_although_someone_has_its_gpu() {
    let (mut memory, [first, _]) = two_gpus();
    take_in(&mut memory, &look_at(0, &[9], &[]));
    let gpus = BTreeSet::from([first]);
    memory.see_containers(&look_at(0, &[9], &[]).own, &[(9, &gpus)].into());
    let mut view = look_at(1, &[9], &[]);
    for block in view.own.blocks.values_mut() {
        block.cur_state = Some("stopped".to_owned());
        block.intended_status = Some("stopped".to_owned());
    }
    take_in(&mut memory, &view);
    view.begun = Duration::from_secs(13);
    let keep = Block {
        held: gpus,
        ..Block::default()
    };
    assert_eq!(memory.judge(&view, SETTLE, &keep, false).doomed, [9].into());
}

/// What the blocks had between them is no use to the next process: a GPU may have
/// changed hands. A block that went while no process ran is forgotten.
#[test]
fn the_file_keeps_no_gpus_and_no_block_that_went() {
    let directory = TempDir::new();
    let file = directory.path().join("proofs.json");
    let (gpus, [_, second]) = two_gpus();
    let mut memory = Memory::new(Some(file.clone()), 7);
    memory.gpus = gpus.gpus;
    for begun in [0, 12, 13] {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
    }
    let own = look_at(13, &[9], &[]).own;
    let renters = BTreeSet::from([second]);
    while memory.fills(&own, Some(&renters)) {}
    assert_eq!(memory.covered(&own).len(), 1);
    let asked = memory.asks(&own, true, false, SETTLE, Duration::from_secs(14));
    asked.expect("a file");
    let kept = fs::read_to_string(&file).expect("a file");
    assert!(kept.contains("asked") && !kept.contains("GPU-"), "{kept}");

    let mut next = Memory::new(Some(file.clone()), 7);
    take_in(&mut next, &look_at(0, &[], &[]));
    assert!(next.is_proved(9), "it may be listed late");
    take_in(&mut next, &look_at(60, &[], &[]));
    assert!(!next.is_proved(9));
    fs::remove_file(file).expect("it was there");
}

/// Whatever went wrong before, a block that came to something ends the wait.
#[test]
fn a_proof_ends_the_wait_for_the_next_try() {
    let (mut memory, _) = two_gpus();
    let why = || AdapterError::Failed("no offer".to_owned());
    for _ in 0..4 {
        memory.put_off(why(), None, Duration::ZERO);
    }
    let mut is_put_off = |begun| {
        take_in(&mut memory, &look_at(begun, &[9], &[]));
        memory
            .is_put_off(&[], 0, Duration::from_secs(begun))
            .is_some()
    };
    assert_eq!([0, 12, 13].map(&mut is_put_off), [true, true, false]);
}

#[test]
fn the_pause_that_vast_names_is_understood() {
    let named = |text| threshold(text).map(|pause| pause.as_millis());
    let text = "API requests too frequent: endpoint threshold=4.5";
    assert_eq!(named(text), Some(4600));
    assert_eq!(named("endpoint threshold=3.0."), Some(3100));
    assert_eq!(named("API requests too frequent"), None);
    assert_eq!(named("threshold=..."), None);
    // Longer than an hour is not believed.
    assert_eq!(named("threshold=90"), Some(90_100));
    assert_eq!(named("threshold=9999999999999999999999"), Some(3_600_100));

    let named = |text| retry_after(text).map(|pause| pause.as_millis());
    let text = r#"{"error": "HTTPTooManyRequests", "msg": "API requests too frequent",
        "retry_after": 2, "limit": 10.0, "remaining": 0}"#;
    assert_eq!(named(text), Some(2100));
    assert_eq!(named(r#"{"retry_after": -1}"#), None);
    assert_eq!(named("API requests too frequent"), None);
}

/// Vast answers some addresses without it with a redirect, which hostmux does not follow.
#[test]
fn every_address_ends_in_a_slash() {
    for (method, path, _) in CALLS.iter().chain(LISTING_CALLS) {
        assert!(path.ends_with('/'), "{method} {path}");
    }
}

#[test]
fn a_page_token_cannot_change_the_address() {
    let after = Some("a=&b/#".to_owned());
    let path = Call::Instances { after }.path(7);
    assert_eq!(
        path,
        "/api/v1/instances/?limit=25&after_token=a%3D%26b%2F%23"
    );
}

#[test]
fn a_refusal_names_the_permission_that_is_missing() {
    let words = "Authorization Error. Your key lacks the instance_write permission group which is \
                 required for this action.";
    assert_eq!(missing_permission(words).as_deref(), Some("instance_write"));
    assert_eq!(missing_permission("Invalid user key"), None);
    assert_eq!(missing_permission("lacks the <b> permission"), None);
    assert!(!PERMISSIONS.contains(&"machine_write"));
}

/// Every address of Vast's is in the table that the tests and the document
/// check, and a request is made in one place, from that table. This keeps the
/// table honest and stops nobody who means to get round it: what was really
/// sent is checked by the double after every test.
#[test]
fn no_call_is_made_but_those_in_the_table() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/src/adapter/vast");
    let files = fs::read_dir(directory).expect("the adapter's source");
    let mut found = Vec::new();
    for file in files.map(|file| file.expect("a file").path()) {
        let name = file
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        assert!(file.is_file(), "{name}: every part of it is read here");
        if name == "tests.rs" {
            continue;
        }
        let text = fs::read_to_string(&file).expect("a source file");
        if name == "installer.rs" {
            // It has no key, and only asks for a file: at Vast's address and one more.
            for (word, times) in [
                (".call()", 1),
                ("agent.get(", 1),
                ("agent.", 1),
                ("format!(\"{address}/install\")", 1),
                ("://", 1),
                ("Key", 0),
                ("Secret", 0),
                (".send", 0),
                ("header(", 0),
            ] {
                assert_eq!(text.matches(word).count(), times, "{word} in {name}");
            }
            continue;
        }
        assert_eq!(text.matches("api/").count(), text.matches("/api/").count());
        for (at, _) in text.match_indices("/api/") {
            let path = text[at..].split('"').next().expect("a first part");
            found.push((name.clone(), path.to_owned()));
        }
        let count = |word: &str| text.matches(word).count();
        let is_client = name == "client.rs";
        // The address is put together once, from a call's path.
        for (word, times) in [
            (
                "format!(\"{}{}\", self.address, call.path(self.machine))",
                1,
            ),
            ("self.address", 1),
            ("&self.agent", 1),
            ("agent.get(&url)", 1),
            ("agent.post(&url)", 1),
            ("agent.put(&url)", 1),
            ("agent.delete(&url)", 1),
            ("(&url)", 4),
            ("Agent::config_builder", 0),
            ("crate::web::agent(", 1),
            ("&url)", 4),
            ("prepared!(", 4),
            (".send(&body)", 3),
            (".call()", 1),
            ("https:", 1),
        ] {
            assert_eq!(
                count(word),
                if is_client { times } else { 0 },
                "{word} in {name}"
            );
        }
        // The coordinator has no way to list: its adapter is in the other files.
        assert_eq!(count("Call::List {"), usize::from(name == "listing.rs"));
        let is_lister = ["listing.rs", "mod.rs"].contains(&name.as_str());
        assert!(is_lister || count("Lister") == 0, "{name}");
        for word in [
            "TcpStream",
            "UnixStream",
            "std::net",
            "std::process",
            "Command::new",
            "include",
            "http:",
            "ureq",
        ] {
            assert!(
                is_client && word == "ureq" || count(word) == 0,
                "{word} in {name}"
            );
        }
    }
    let listed: Vec<_> = CALLS
        .iter()
        .chain(LISTING_CALLS)
        .chain(EARNINGS_CALLS)
        .map(|(_, path, _)| ("client.rs".to_owned(), (*path).to_owned()))
        .collect();
    assert_eq!(found, listed);
}

#[test]
fn the_key_is_never_shown() {
    let key = Key::new(&format!(" {SECRET}\n")).expect("a key");
    assert!(!format!("{key:?}").contains(SECRET));
    let said = key.clean(&format!("no\nkey {SECRET} {}", "x".repeat(500)));
    assert!(said.starts_with("no key <key> x"), "{said}");
    assert_eq!(said.chars().count(), 200);
    assert_eq!(key.header(), format!("Bearer {SECRET}"));
    for wrong in ["", "short", "two words here", "a-key\r\nHost: elsewhere"] {
        assert!(Key::new(wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn a_key_that_others_can_read_is_refused() {
    let directory = TempDir::new();
    let dir = directory.path();
    let path = dir.join("vast.key");
    fs::write(&path, format!("{SECRET}\n")).expect("a file");
    for (mode, is_right) in [(0o600, true), (0o400, true), (0o640, false), (0o604, false)] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("a mode");
        let read = Key::read(&path);
        assert_eq!(read.is_ok(), is_right, "{mode:o}");
        if let Err(why) = read {
            assert!(why.contains("chmod 600") && !why.contains(SECRET), "{why}");
            assert!(!why.contains("vast.key"), "{why}");
            assert!(
                why.contains("must belong to the coordinator's user"),
                "{why}"
            );
        }
    }
    assert!(Key::read(dir).is_err());
    let missing = Key::read(&dir.join("none")).expect_err("no file");
    assert!(
        missing.contains("must belong to the coordinator's user"),
        "{missing}"
    );
    // The setting may be the key itself.
    let wrong = Key::read(SECRET.as_ref()).expect_err("no path");
    assert!(
        wrong.contains("absolute path") && !wrong.contains(SECRET),
        "{wrong}"
    );
}

#[test]
fn no_part_of_a_key_that_begins_like_another_stays() {
    let others = Others::default();
    others.lock().expect("the keys").extend([
        "invented-key".to_owned(),
        "invented-key-and-more-of-it".to_owned(),
    ]);
    let key = Key::new("invented-key-and").expect("a key").beside(others);
    let words = "invented-key-and-more-of-it invented-key-and invented-key";
    assert_eq!(key.clean(words), "<key> <key> <key>");
}
