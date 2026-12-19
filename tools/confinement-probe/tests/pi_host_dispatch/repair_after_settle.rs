//! A repair admitted after the live bridge is proven stopped stays pending.
//! Reopen can still deliver it. A cancel on that stopped bridge does not
//! supersede it: nothing was asked about it. The next owner generation asks
//! Pi and closes it.
use switchyard_core::{CommandBody, Host, Phase};

use super::{World, admit, until};

fn command_state(host: &Host, mission: &str, kind: &str) -> String {
    host.snapshot(mission)
        .unwrap()
        .commands
        .iter()
        .find(|command| command.kind == kind)
        .unwrap_or_else(|| panic!("missing {kind}"))
        .state
        .clone()
}

fn proven_bridge_with_pending_repair() -> (World, Host) {
    let (world, mut host) = World::new("answer");
    host.dispatch_pending(&world.mission).unwrap();
    until(&mut host, &world.mission, |value| {
        value["piHost"]["observation"]["runtimeIdle"] == true
    });
    let proof = host.stop_live_bridge_for_test(&world.mission).unwrap();
    assert_eq!(proof["proven"], true, "{proof}");
    rusqlite::Connection::open(world.db())
        .unwrap()
        .execute(
            "UPDATE missions SET phase='awaiting_review' WHERE id=?1",
            [&world.mission],
        )
        .unwrap();
    admit(
        &mut host,
        &world.mission,
        CommandBody::RequestChanges {
            feedback: "hold the repair".into(),
            within_frozen: true,
        },
    );
    let error = host.dispatch_pending(&world.mission).unwrap_err();
    assert_eq!(error.category(), "repair_after_settle", "{error}");
    assert_eq!(
        command_state(&host, &world.mission, "request_changes"),
        "pending"
    );
    (world, host)
}

#[test]
fn repair_after_proven_stop_stays_pending_and_reopen_can_deliver_it() {
    let (world, host) = proven_bridge_with_pending_repair();
    drop(host);
    let mut host = world.reopen();
    match host.dispatch_pending(&world.mission) {
        Ok(_) => {}
        Err(error) => assert_ne!(
            error.category(),
            "repair_after_settle",
            "a new generation is not the settled bridge: {error}"
        ),
    }
    let state = command_state(&host, &world.mission, "request_changes");
    assert!(
        state == "pending" || state == "acknowledged" || state == "reconciled",
        "repair must stay deliverable, got {state}"
    );
}

/// A stopped bridge cannot be asked. Cancel there supersedes only work a
/// live bridge was seen not to have. The repair was admitted after the stop,
/// so it stays pending and the mission is cancelled all the same. The next
/// owner generation opens a bridge for the cancelled mission, learns that Pi
/// has no record of the repair, and supersedes it.
#[test]
fn cancel_leaves_a_repair_admitted_after_settle_for_the_next_generation() {
    let (world, mut host) = proven_bridge_with_pending_repair();
    admit(&mut host, &world.mission, CommandBody::Cancel);
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        command_state(&host, &world.mission, "request_changes"),
        "pending"
    );
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
    drop(host);

    let mut host = world.reopen();
    host.dispatch_pending(&world.mission).unwrap();
    assert_eq!(
        command_state(&host, &world.mission, "request_changes"),
        "superseded"
    );
    assert_eq!(
        host.snapshot(&world.mission).unwrap().phase,
        Phase::Cancelled
    );
}
