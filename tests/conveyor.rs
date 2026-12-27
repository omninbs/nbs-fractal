//! Integration tests for the Conveyor layout: timing conservation, global
//! parity isolation, coarse chained-repeater priority, palette completeness,
//! schematic round-trip, and bounded row continuation.

use litematica::model::document::Document;
use litematica::task::decompress::gzip_with_limit;
use nbs_fractal::layout::blocks::ToneBlocks;
use nbs_fractal::layout::compact::CompactLayout;
use nbs_fractal::layout::conveyor::{
    ConveyorError, ConveyorLayout, MultiConveyorLayout, RowLayout,
};
use nbs_fractal::layout::conveyor::{Signal, SliceTemplate, State};
use nbs_fractal::layout::{Events, Layout, Metadata};
use nbs_fractal::{BlockPos, BlockState, Playable, RedStoneTick};
use rsnbs::note::{Instrument, Key, Tone};
use std::collections::{BTreeMap, HashSet};
use std::num::NonZero;

fn tone(offset: u8) -> Tone {
    Tone {
        instrument: Instrument::Harp,
        key: Key::try_from(33 + (offset % 25)).unwrap(),
    }
}

/// Simulates a conveyor row's slice sequence, verifying timing, note multiset,
/// parity contract, signal strength, and chained-repeater priority rules.
fn verify_row(
    row: &RowLayout,
    expected: &[(RedStoneTick, Tone)],
    coarse: Option<NonZero<RedStoneTick>>,
    start_z_odd: bool,
) {
    let slices = row.slices();
    let max_rep = coarse.map_or(4, |c| c.get().min(4));
    let strict = coarse.is_some_and(|c| c.get() <= 4);

    // 1. Check palette completeness & global parity contract on actual blocks
    let mut palette = HashSet::new();
    row.block_palette(&mut palette);
    let size = row.size();
    let z_shift = if row.south_bound() {
        usize::from(start_z_odd)
    } else {
        // For northbound rows, slice 0 sits at z = slices.len() - 1
        let top_parity = (slices.len().saturating_sub(1)) % 2;
        usize::from(start_z_odd) ^ top_parity
    };
    for pos in size.cartesian_positions() {
        if let Some(block) = row.get_block(pos) {
            if block != BlockState::AIR {
                assert!(
                    palette.contains(&block),
                    "block {:?} at {:?} missing from block_palette",
                    block,
                    pos
                );
            }
            if pos.y == 1 && block.name.as_ref() == "minecraft:redstone_wire" {
                let world_z_odd = ((pos.z as usize) + z_shift) % 2 == 1;
                if pos.x == 0 {
                    assert!(
                        !world_z_odd,
                        "x=0 wire at {:?} violated even-z parity contract",
                        pos
                    );
                } else if pos.x == 2 {
                    assert!(
                        world_z_odd,
                        "x=2 wire at {:?} violated odd-z parity contract",
                        pos
                    );
                }
            }
        }
    }

    // 2. Trace electrical timing, notes, signal strength, and coarse priority
    let mut tick: RedStoneTick = 0; // first Repeater(1) shifts tick=0 -> 1
    let mut played: BTreeMap<RedStoneTick, Vec<Tone>> = BTreeMap::new();
    let mut i = 0;
    let mut prev_repeater = false;
    let mut signal: i32 = 0;

    while i < slices.len() {
        match slices[i] {
            SliceTemplate::Repeater { delay, .. } => {
                assert!((1..=max_rep).contains(&delay), "invalid delay {delay}");
                if strict && max_rep == 1 {
                    assert!(!prev_repeater, "coarse=1 must not chain two repeaters");
                }
                let next_is_rep = matches!(slices.get(i + 1), Some(SliceTemplate::Repeater { .. }));
                if strict && prev_repeater && !next_is_rep {
                    assert!(
                        delay < max_rep,
                        "terminal chained repeater delay {delay} must be < {max_rep}"
                    );
                }
                tick += delay;
                prev_repeater = true;
                signal = 16;
                i += 1;
            }
            SliceTemplate::SinkNotes { notes } => {
                for t in notes.into_iter().flatten() {
                    played.entry(tick).or_default().push(t);
                }
                prev_repeater = false;
                signal = 0;
                i += 1;
            }
            SliceTemplate::WireNotes { notes } => {
                signal -= 1;
                assert!(signal >= 1, "y=2 wire signal died at slice {i}");
                for t in notes.into_iter().flatten() {
                    played.entry(tick).or_default().push(t);
                }
                prev_repeater = false;
                i += 1;
            }
            SliceTemplate::Ramp {
                note,
                entry_east,
                up: false,
                wire: prev_wire,
                ..
            } => {
                if prev_wire {
                    assert!(signal >= 3, "drop-down wire died at slice {i}");
                } else {
                    assert!(prev_repeater, "no-wire Entry must follow a Repeater");
                }
                if let Some(t) = note {
                    played.entry(tick).or_default().push(t);
                }
                let SliceTemplate::LoopTurn {
                    delay: entry_delay,
                    entry_east: ne,
                    far: false,
                    ..
                } = slices[i + 1]
                else {
                    panic!("entry Ramp must be followed by near LoopTurn");
                };
                assert_eq!(ne, entry_east);

                let mut entry_lane = vec![entry_delay];
                let mut center_rev = Vec::new();
                let mut exit_lane = Vec::new();
                let mut j = i + 2;
                while let SliceTemplate::LoopMid {
                    entry_lane: el,
                    center_delay: cd,
                    exit_lane: xl,
                    entry_east: me,
                    ..
                } = slices[j]
                {
                    assert_eq!(me, entry_east);
                    entry_lane.push(el);
                    center_rev.push(cd);
                    exit_lane.push(xl);
                    j += 1;
                }
                let SliceTemplate::LoopTurn {
                    delay: exit_delay,
                    entry_east: fe,
                    far: true,
                    ..
                } = slices[j]
                else {
                    panic!("LoopMid must be followed by far LoopTurn");
                };
                assert_eq!(fe, entry_east);
                exit_lane.push(exit_delay);

                let loop_len = j - i; // Near + Mids + Far
                assert!(
                    loop_len >= 4 && loop_len % 2 == 0,
                    "loop len {loop_len} not even >= 4"
                );

                // Validate priority rules inside all three lanes
                let check_lane = |lane: &[RedStoneTick]| {
                    for (idx, &d) in lane.iter().enumerate() {
                        assert!(d <= max_rep, "lane delay {d} exceeds {max_rep}");
                        if d > 0 && strict {
                            let prev_rep = idx > 0 && lane[idx - 1] > 0;
                            let next_non_diode = idx + 1 == lane.len() || lane[idx + 1] == 0;
                            if prev_rep && next_non_diode {
                                assert!(
                                    d < max_rep,
                                    "chained lane repeater {d} must be < {max_rep}"
                                );
                            }
                        }
                    }
                };
                let center_flow: Vec<_> = center_rev.into_iter().rev().collect();
                check_lane(&entry_lane);
                check_lane(&center_flow);
                check_lane(&exit_lane);
                assert!(center_flow.iter().all(|&d| d > 0));

                let loop_delay: RedStoneTick = entry_lane.iter().sum::<RedStoneTick>()
                    + center_flow.iter().sum::<RedStoneTick>()
                    + exit_lane.iter().sum::<RedStoneTick>();
                tick += loop_delay;

                let SliceTemplate::Ramp {
                    note,
                    entry_east: xe,
                    up: true,
                    ..
                } = slices[j + 1]
                else {
                    panic!("far LoopTurn must be followed by ascending Ramp");
                };
                assert_eq!(xe, entry_east);
                if let Some(t) = note {
                    played.entry(tick).or_default().push(t);
                }
                prev_repeater = false;
                signal = 14;
                i = j + 2;
            }
            other => panic!(
                "unexpected standalone slice at {i}: {:?}",
                std::mem::discriminant(&other)
            ),
        }
    }

    // Compare expected (shifted by +1 from initial RedStoneTick::MAX) vs played
    let mut want: BTreeMap<RedStoneTick, Vec<Tone>> = BTreeMap::new();
    for &(t, n) in expected {
        want.entry(t + 1).or_default().push(n);
    }
    assert_eq!(played.len(), want.len(), "tick count mismatch");
    for (t, mut got_notes) in played {
        let mut exp_notes = want.remove(&t).expect("unexpected tick");
        got_notes.sort_by_key(|n| (n.key.minecraft_note(), format!("{:?}", n.instrument)));
        exp_notes.sort_by_key(|n| (n.key.minecraft_note(), format!("{:?}", n.instrument)));
        assert_eq!(got_notes, exp_notes, "notes mismatch at tick {t}");
    }
}

#[test]
fn short_and_long_delays_across_coarse_modes() {
    let mut notes = Vec::new();
    let mut t = 0u32;
    let gaps = [
        1, 2, 3, 4, 5, 7, 8, 11, 12, 16, 17, 18, 20, 21, 24, 25, 29, 32, 33, 45, 56, 57, 80, 95,
    ];
    for (idx, &gap) in gaps.iter().enumerate() {
        let chord = (idx % 6) + 1;
        for c in 0..chord {
            notes.push((t, tone((idx + c) as u8)));
        }
        t += gap;
    }
    notes.push((t, tone(0)));

    for coarse in [
        None,
        NonZero::new(1),
        NonZero::new(2),
        NonZero::new(3),
        NonZero::new(4),
    ] {
        for south_bound in [true, false] {
            let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
            let mut state = State::default();
            let row = RowLayout::from_events(&mut events, &mut state, coarse, None, south_bound);
            verify_row(&row, &notes, coarse, false);
        }
    }
}

#[test]
fn matches_conveyor_litematic_32rt_loop_geometry() {
    // 1 note at t=0, 32rt wait, 2 notes at t=32 -> must emit L=4 32rt loop with direct Entry
    let notes = vec![(0, tone(0)), (32, tone(2)), (32, tone(3))];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, None, true);
    verify_row(&row, &notes, None, false);

    // Expect: Repeater(1), Entry(1 note, !prev_wire), LoopNear(4), LoopMid(4,4,4) x2, LoopFar(4), Exit(1 note), WireNotes(1 note)
    assert_eq!(row.slices().len(), 8);
    assert!(matches!(
        row.slices()[0],
        SliceTemplate::Repeater { delay: 1, .. }
    ));
    assert!(matches!(
        row.slices()[1],
        SliceTemplate::Ramp {
            note: Some(_),
            up: false,
            wire: false,
            entry_east: true,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[2],
        SliceTemplate::LoopTurn {
            delay: 4,
            far: false,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[3],
        SliceTemplate::LoopMid {
            entry_lane: 4,
            center_delay: 4,
            exit_lane: 4,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[4],
        SliceTemplate::LoopMid {
            entry_lane: 4,
            center_delay: 4,
            exit_lane: 4,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[5],
        SliceTemplate::LoopTurn {
            delay: 4,
            far: true,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[6],
        SliceTemplate::Ramp {
            note: Some(_),
            up: true,
            wire: true,
            ..
        }
    ));
    assert!(matches!(row.slices()[7], SliceTemplate::WireNotes { .. }));
}

#[test]
fn matches_conveyor1_v2_short_delay_chords() {
    // Reproduces conveyor1_v2: 3 notes -> 2rt -> 2 notes -> 2rt -> 4 notes -> 2rt -> 6 notes
    let notes = vec![
        (1, tone(0)),
        (1, tone(1)),
        (1, tone(2)),
        (3, tone(3)),
        (3, tone(4)),
        (5, tone(5)),
        (5, tone(6)),
        (5, tone(7)),
        (5, tone(8)),
        (7, tone(9)),
        (7, tone(10)),
        (7, tone(11)),
        (7, tone(12)),
        (7, tone(13)),
        (7, tone(14)),
    ];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, None, true);
    verify_row(&row, &notes, None, false);

    // Slice 1 = 3-note SinkNotes, Slice 3 = 2-note SinkNotes ([center, x=2, None])
    assert!(matches!(
        row.slices()[1],
        SliceTemplate::SinkNotes {
            notes: [Some(_), Some(_), Some(_)]
        }
    ));
    assert!(matches!(
        row.slices()[3],
        SliceTemplate::SinkNotes {
            notes: [Some(_), Some(_), None]
        }
    ));
    // Verify 2-note SinkNotes places air at x=0, note at x=1 and x=2
    let z = 3;
    assert_eq!(
        row.get_block_or_air(BlockPos::new(0, 1, z)),
        BlockState::AIR
    );
    assert_eq!(
        row.get_block(BlockPos::new(1, 1, z)).unwrap().name.as_ref(),
        "minecraft:note_block"
    );
    assert_eq!(
        row.get_block(BlockPos::new(2, 1, z)).unwrap().name.as_ref(),
        "minecraft:note_block"
    );
}

#[test]
fn middle_row_wire_first_allocation_uses_six_repeaters_at_24rt() {
    // 24rt with coarse=None: L=4 should use 6 repeaters + 2 optional wires (entry_lane=0, exit_lane=0)
    let notes = vec![(0, tone(0)), (24, tone(1))];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, None, true);
    verify_row(&row, &notes, None, false);

    assert!(matches!(
        row.slices()[3],
        SliceTemplate::LoopMid {
            entry_lane: 0,
            center_delay: 4,
            exit_lane: 4,
            ..
        }
    ));
    assert!(matches!(
        row.slices()[4],
        SliceTemplate::LoopMid {
            entry_lane: 4,
            center_delay: 4,
            exit_lane: 0,
            ..
        }
    ));
}

#[test]
fn refreshes_signal_before_conveyor_after_long_chord() {
    // 28 notes at t=0 -> 14 WireNotes cols (signal drops to 2 < 3), then 30rt wait
    let mut notes: Vec<_> = (0..28).map(|i| (0, tone(i))).collect();
    notes.push((30, tone(0)));

    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, None, true);
    verify_row(&row, &notes, None, false);
}

#[test]
fn back_to_back_conveyor_loops_preserve_parity_and_timing() {
    let notes = vec![
        (0, tone(0)),
        (30, tone(1)),
        (60, tone(2)),
        (60, tone(3)),
        (95, tone(4)),
        (95, tone(5)),
        (95, tone(6)),
        (140, tone(7)),
    ];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, NonZero::new(4), None, true);
    verify_row(&row, &notes, NonZero::new(4), false);
}

#[test]
fn bounded_rows_never_split_a_loop_and_drain_all_events() {
    let notes = vec![
        (0, tone(0)),
        (45, tone(1)),
        (45, tone(2)),
        (90, tone(3)),
        (92, tone(4)),
        (160, tone(5)),
    ];
    let limit = NonZero::new(10);
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let mut rows = Vec::new();
    while events.pending().is_some() {
        let south = rows.len() % 2 == 0;
        let row = RowLayout::from_events(&mut events, &mut state, NonZero::new(4), limit, south);
        assert!(row.slices().len() <= 10);
        assert!(!row.slices().is_empty());
        rows.push(row);
    }
    assert!(rows.len() >= 2);
}

#[test]
fn bounded_row_closing_preserves_turn_priority_and_exit_wire() {
    // Case 1: bounded row ends on a chained repeater while wait > coarse -> must cap at coarse - 1
    let notes = vec![(15, tone(0))];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(
        &mut events,
        &mut state,
        NonZero::new(4),
        NonZero::new(2),
        true,
    );
    assert_eq!(row.slices().len(), 2);
    assert!(matches!(
        row.slices()[0],
        SliceTemplate::Repeater { delay: 4, .. }
    ));
    assert!(matches!(
        row.slices()[1],
        SliceTemplate::Repeater { delay: 3, .. }
    ));
    assert_eq!(state.signal, Signal::Repeater);

    // Case 2: bounded row ends exactly on Exit with more events pending -> next_wire must be true
    let notes = vec![(0, tone(0)), (28, tone(1)), (32, tone(2))];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, NonZero::new(7), true);
    assert_eq!(row.slices().len(), 7);
    assert!(matches!(
        row.slices()[6],
        SliceTemplate::Ramp {
            up: true,
            wire: true,
            ..
        }
    ));
    assert_eq!(state.signal, Signal::Wire(14));
    assert!(events.pending().is_some());
}

#[test]
fn northbound_loop_matches_conveyor_litematic_block_states() {
    // Northbound 32rt loop with Entry(prev_wire=true, entry_east=true) at odd world z=7,
    // matching something/conveyor.litematic z=7..=2 verbatim on y=1 and y=2.
    let notes = vec![
        (0, tone(0)),
        (0, tone(1)),
        (0, tone(2)),
        (32, tone(3)),
        (32, tone(4)),
    ];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    // For northbound row of 9 slices (z=8 down to z=0):
    // slice 0 (z=8, even): Repeater(1)
    // slice 1 (z=7, odd):  WireNotes(2) -> wait: put z_odd=true at start so slice 2 lands on odd z!
    let mut state = State {
        z_odd: true,
        ..State::default()
    };
    let row = RowLayout::from_events(&mut events, &mut state, None, None, false);
    verify_row(&row, &notes, None, true);

    // Slice 2 is Entry (prev_wire=true, entry_east=true, south_bound=false) -> z = 6 in row (world odd)
    // Check exact redstone properties matching conveyor.litematic z=7..=2:
    let entry_z = (row.slices().len() - 1 - 2) as i32;
    let entry_top = row.get_block(BlockPos::new(1, 2, entry_z)).unwrap();
    assert_eq!(
        entry_top.properties.get("east").map(AsRef::as_ref),
        Some("side")
    );
    assert_eq!(
        entry_top.properties.get("south").map(AsRef::as_ref),
        Some("side")
    );
    let entry_drop = row.get_block(BlockPos::new(2, 1, entry_z)).unwrap();
    assert_eq!(
        entry_drop.properties.get("west").map(AsRef::as_ref),
        Some("up")
    );
    assert_eq!(
        entry_drop.properties.get("north").map(AsRef::as_ref),
        Some("side")
    );

    let near_z = entry_z - 1;
    assert_eq!(
        row.get_block(BlockPos::new(1, 1, near_z))
            .unwrap()
            .name
            .as_ref(),
        "minecraft:target"
    );
    let near_rep = row.get_block(BlockPos::new(2, 1, near_z)).unwrap();
    assert_eq!(
        near_rep.properties.get("facing").map(AsRef::as_ref),
        Some("south")
    );
    assert_eq!(
        near_rep.properties.get("delay").map(AsRef::as_ref),
        Some("4")
    );
    let near_wire = row.get_block(BlockPos::new(0, 1, near_z)).unwrap();
    assert_eq!(
        near_wire.properties.get("east").map(AsRef::as_ref),
        Some("side")
    );
    assert_eq!(
        near_wire.properties.get("north").map(AsRef::as_ref),
        Some("side")
    );

    let mid1_z = entry_z - 2;
    let mid_center = row.get_block(BlockPos::new(1, 1, mid1_z)).unwrap();
    assert_eq!(
        mid_center.properties.get("facing").map(AsRef::as_ref),
        Some("north")
    );

    let far_z = entry_z - 4;
    assert_eq!(
        row.get_block(BlockPos::new(1, 1, far_z))
            .unwrap()
            .name
            .as_ref(),
        "minecraft:target"
    );
    let far_wire = row.get_block(BlockPos::new(2, 1, far_z)).unwrap();
    assert_eq!(
        far_wire.properties.get("south").map(AsRef::as_ref),
        Some("side")
    );
    assert_eq!(
        far_wire.properties.get("west").map(AsRef::as_ref),
        Some("side")
    );

    let exit_z = entry_z - 5;
    let exit_climb = row.get_block(BlockPos::new(0, 1, exit_z)).unwrap();
    assert_eq!(
        exit_climb.properties.get("east").map(AsRef::as_ref),
        Some("up")
    );
    assert_eq!(
        exit_climb.properties.get("south").map(AsRef::as_ref),
        Some("side")
    );
    let exit_top = row.get_block(BlockPos::new(1, 2, exit_z)).unwrap();
    assert_eq!(
        exit_top.properties.get("west").map(AsRef::as_ref),
        Some("side")
    );
    assert_eq!(
        exit_top.properties.get("north").map(AsRef::as_ref),
        Some("side")
    );
}

#[test]
fn empty_and_litematic_round_trip() {
    let empty: Vec<(RedStoneTick, Tone)> = Vec::new();
    let layout = ConveyorLayout::new(empty, None, None, 0);
    assert_eq!(layout.size().x, 0);

    let track1 = vec![(0, tone(0)), (32, tone(1)), (35, tone(2))];
    let track2 = vec![(5, tone(3)), (40, tone(4)), (40, tone(5))];
    let multi =
        MultiConveyorLayout::new([(track1, None), (track2, NonZero::new(4))], None, 0, true);
    let mut bytes = Vec::new();
    multi
        .as_litematic(
            Metadata {
                name: "Conveyor Test",
                description: "Round-trip",
                author: "nbs-fractal",
                minecraft_data_version: 2975,
            },
            &mut bytes,
        )
        .unwrap();
    let nbt = gzip_with_limit(&bytes, 1 << 20).unwrap();
    let doc = Document::parse(&nbt).unwrap();
    assert_eq!(doc.regions[0].size(), multi.size());
}

#[test]
fn prefix_repeater_saves_one_column_just_above_loop_capacity() {
    // 4-note chord at t=0 (ends on Wire(14)), then 35rt wait (just over L=4 max 32rt):
    // Repeater(4) + Entry(!prev_wire) + L=4 (31rt) + Exit = 7 cols instead of 8 cols for L=6.
    let notes = vec![
        (0, tone(0)),
        (0, tone(1)),
        (0, tone(2)),
        (0, tone(3)),
        (35, tone(4)),
    ];
    let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let row = RowLayout::from_events(&mut events, &mut state, None, None, true);
    verify_row(&row, &notes, None, false);

    // Repeater(1) + 2*WireNotes + Repeater(4) + Entry + 4 loop + Exit = 10 slices (vs 11 for L=6)
    assert_eq!(row.len(), 10);
    assert!(matches!(
        row.slices()[3],
        SliceTemplate::Repeater { delay: 4, .. }
    ));
    assert!(matches!(
        row.slices()[4],
        SliceTemplate::Ramp {
            up: false,
            wire: false,
            ..
        }
    ));
}

#[test]
fn exhaustive_single_wait_sweep_1_to_120_rt() {
    for coarse in [
        None,
        NonZero::new(1),
        NonZero::new(2),
        NonZero::new(3),
        NonZero::new(4),
    ] {
        for wait in 1..=120u32 {
            // Test both chord-absorbed entry (1 note) and empty entry (4 notes)
            for chord in [1usize, 4] {
                let mut notes: Vec<_> = (0..chord).map(|i| (0, tone(i as u8))).collect();
                notes.push((wait, tone(10)));
                let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
                let mut state = State::default();
                let row = RowLayout::from_events(&mut events, &mut state, coarse, None, true);
                verify_row(&row, &notes, coarse, false);
            }
        }
    }
}

#[test]
fn pseudo_random_song_stress_and_sparse_density_win() {
    // Deterministic xorshift song with 200 groups, mixed 1..=8 note chords & 1..=120rt gaps
    let mut seed = 0x1234_5678u32;
    let mut next_u32 = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut notes = Vec::new();
    let mut t = 0u32;
    for _ in 0..200 {
        let chord = ((next_u32() % 8) + 1) as usize;
        for c in 0..chord {
            notes.push((t, tone((c as u8).wrapping_add((t % 25) as u8))));
        }
        t += (next_u32() % 120) + 1;
    }

    for coarse in [None, NonZero::new(2), NonZero::new(3), NonZero::new(4)] {
        for south in [true, false] {
            let mut events = Events::new(notes.iter().copied().peekable(), RedStoneTick::MAX);
            let mut state = State::default();
            let row = RowLayout::from_events(&mut events, &mut state, coarse, None, south);
            verify_row(&row, &notes, coarse, false);
        }
    }

    // On sparse long-delay tracks, Conveyor beats Compact substantially (approaching 1/3 as gap grows)
    let sparse_48: Vec<_> = (0..20).map(|i| (i * 48, tone(i as u8))).collect();
    let conv_48 = ConveyorLayout::new(sparse_48.iter().copied(), None, None, 0);
    let comp_48 = CompactLayout::new(Playable::new(sparse_48.iter().copied(), &[]), None, None, 0);
    assert!(
        conv_48.size().z * 3 < comp_48.size().z * 2,
        "expected Conveyor ({}) to be < 2/3 of Compact ({}) on 48rt sparse track",
        conv_48.size().z,
        comp_48.size().z
    );

    let sparse_96: Vec<_> = (0..20).map(|i| (i * 96, tone(i as u8))).collect();
    let conv_96 = ConveyorLayout::new(sparse_96.iter().copied(), None, None, 0);
    let comp_96 = CompactLayout::new(Playable::new(sparse_96.iter().copied(), &[]), None, None, 0);
    assert!(
        conv_96.size().z * 2 < comp_96.size().z,
        "expected Conveyor ({}) to be < half of Compact ({}) on 96rt sparse track",
        conv_96.size().z,
        comp_96.size().z
    );
}

#[test]
fn chord_overflow_returns_clear_track_and_tick_error() {
    // 30 simultaneous notes after a repeater fit the 15-block wire limit exactly.
    let ok_30: Vec<_> = (0..30).map(|i| (0, tone(i))).collect();
    assert!(ConveyorLayout::try_new(ok_30, None, None, 0).is_ok());

    // 31 simultaneous notes on track 1 at tick 0 must return ChordOverflow, not panic.
    let err_31: Vec<_> = (0..31).map(|i| (0, tone(i))).collect();
    let err = ConveyorLayout::try_new(err_31, None, None, 0)
        .err()
        .unwrap();
    assert_eq!(
        err,
        ConveyorError::ChordOverflow {
            track: 0,
            tick: 0,
            notes: 31,
            limit: 30,
        }
    );
    let msg = err.to_string();
    assert!(msg.contains("track 1") && msg.contains("tick 0") && msg.contains("31"));

    // Multi-track: track 2 overflowing at tick 12 with 32 notes reports track=1, tick=12.
    let trk1 = vec![(0, tone(0)), (12, tone(1))];
    let trk2: Vec<_> = (0..32).map(|i| (12, tone(i))).collect();
    let err = MultiConveyorLayout::try_new([(trk1, None), (trk2, None)], None, 0, false)
        .err()
        .unwrap();
    assert_eq!(
        err,
        ConveyorError::ChordOverflow {
            track: 1,
            tick: 12,
            notes: 32,
            limit: 30,
        }
    );
    let msg = err.to_string();
    assert!(msg.contains("track 2") && msg.contains("tick 12") && msg.contains("32"));

    // Post-Exit wire starts at strength 14 -> max 27 notes (1 on Exit + 13*2 on WireNotes).
    let mut after_exit = vec![(0, tone(0))];
    after_exit.extend((0..28).map(|i| (30, tone(i))));
    let err = ConveyorLayout::try_new(after_exit, None, None, 0)
        .err()
        .unwrap();
    assert_eq!(
        err,
        ConveyorError::ChordOverflow {
            track: 0,
            tick: 30,
            notes: 28,
            limit: 27,
        }
    );

    // Splitting 31 notes into 16 + 15 across two tracks succeeds cleanly.
    let half_a: Vec<_> = (0..16).map(|i| (0, tone(i))).collect();
    let half_b: Vec<_> = (16..31).map(|i| (0, tone(i))).collect();
    assert!(MultiConveyorLayout::try_new([(half_a, None), (half_b, None)], None, 0, false).is_ok());

    // Bounded multi-row (max_cols = 2): 31-note overflow must report 31/30, not 1/0.
    let err_31: Vec<_> = (0..31).map(|i| (0, tone(i))).collect();
    let mut events = Events::new(err_31.into_iter().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let mut overflow = None;
    while events.pending().is_some() {
        match RowLayout::try_from_events(&mut events, &mut state, None, NonZero::new(2), true) {
            Ok(_) => {}
            Err(err) => {
                overflow = Some(err);
                break;
            }
        }
    }
    assert_eq!(
        overflow,
        Some(ConveyorError::ChordOverflow {
            track: 0,
            tick: 0,
            notes: 31,
            limit: 30,
        })
    );
}

#[test]
fn filters_out_of_range_keys_and_custom_instruments() {
    // 30 playable notes + 1 out-of-range key (key 0 < F#3) must succeed with 30 note blocks.
    let mut mixed: Vec<_> = (0..30).map(|i| (0, tone(i))).collect();
    mixed.push((
        0,
        Tone {
            instrument: Instrument::Harp,
            key: Key::try_from(0).unwrap(),
        },
    ));
    let layout = ConveyorLayout::try_new(mixed, None, None, 0).unwrap();
    let nb_count = layout
        .size()
        .cartesian_positions()
        .filter_map(|p| layout.get_block(p))
        .filter(|b| b.name.as_ref() == "minecraft:note_block")
        .count();
    assert_eq!(nb_count, 30);

    // A custom instrument must be filtered out rather than emitting invalid instrument=custom.
    let custom = vec![(
        0,
        Tone {
            instrument: Instrument::Custom(0),
            key: Key::try_from(45).unwrap(),
        },
    )];
    let empty = ConveyorLayout::try_new(custom, None, None, 0).unwrap();
    assert_eq!(empty.size().x, 0);
}

#[test]
fn dense_short_delay_stacking_and_multi_row_overflow_counts() {
    // 1) Dense 1rt/2rt chords up to 30 notes with interleaved OOR + custom notes:
    //    pure unplayable ticks must not drift timing, and 3 valid + 1 OOR stays 1-col SinkNotes.
    let mut notes = Vec::new();
    for c in 0..3 {
        notes.push((0, tone(c)));
    }
    notes.push((
        0,
        Tone {
            instrument: Instrument::Harp,
            key: Key::try_from(32).unwrap(), // OOR
        },
    ));
    notes.push((
        1,
        Tone {
            instrument: Instrument::Custom(0),
            key: Key::try_from(45).unwrap(), // pure custom tick
        },
    ));
    for c in 0..30 {
        notes.push((2, tone(c)));
    }
    notes.push((
        2,
        Tone {
            instrument: Instrument::Harp,
            key: Key::try_from(87).unwrap(), // OOR on 30-note chord
        },
    ));
    for c in 0..30 {
        notes.push((3, tone(c))); // back-to-back 30-note chord 1rt later!
    }
    let layout = ConveyorLayout::try_new(notes, NonZero::new(4), None, 0).unwrap();
    let nb_count = layout
        .size()
        .cartesian_positions()
        .filter_map(|p| layout.get_block(p))
        .filter(|b| b.name.as_ref() == "minecraft:note_block")
        .count();
    assert_eq!(nb_count, 63);

    // 2) Multi-row bounded (max_cols = 2, 3, 5) after dense short delays:
    //    31-note chord at tick 5 must always report 31/30; 28-note chord after Exit reports 28/27.
    let mut dense_31 = vec![(0, tone(0)), (1, tone(1)), (2, tone(2)), (4, tone(3))];
    dense_31.extend((0..31).map(|i| (5, tone(i))));
    for width in [2usize, 3, 5] {
        let mut events = Events::new(dense_31.iter().copied().peekable(), RedStoneTick::MAX);
        let mut state = State::default();
        let mut err = None;
        while events.pending().is_some() {
            if let Err(e) =
                RowLayout::try_from_events(&mut events, &mut state, None, NonZero::new(width), true)
            {
                err = Some(e);
                break;
            }
        }
        assert_eq!(
            err,
            Some(ConveyorError::ChordOverflow {
                track: 0,
                tick: 5,
                notes: 31,
                limit: 30,
            })
        );
    }

    // 28-note chord right after a 24rt Conveyor loop across max_cols = 7 -> must report 28/27.
    let mut post_exit_28 = vec![(0, tone(0))];
    post_exit_28.extend((0..28).map(|i| (24, tone(i))));
    let mut events = Events::new(post_exit_28.into_iter().peekable(), RedStoneTick::MAX);
    let mut state = State::default();
    let mut err = None;
    while events.pending().is_some() {
        if let Err(e) =
            RowLayout::try_from_events(&mut events, &mut state, None, NonZero::new(7), true)
        {
            err = Some(e);
            break;
        }
    }
    assert_eq!(
        err,
        Some(ConveyorError::ChordOverflow {
            track: 0,
            tick: 24,
            notes: 28,
            limit: 27,
        })
    );
}

#[test]
fn folded_rows_preserve_notes_and_obey_coarse() {
    // Mixed ranges exercise loops, short chords, and row boundaries.
    let gaps = [1, 2, 3, 6, 24, 32, 5, 18, 35, 1, 4, 45, 2, 16, 24];
    let mut notes = Vec::new();
    let mut tick = 0u32;
    for (group, &gap) in gaps.iter().enumerate() {
        for note in 0..(group % 5 + 1) {
            notes.push((tick, tone((group + note) as u8)));
        }
        tick += gap;
    }
    let mut expected: BTreeMap<(String, String), usize> = BTreeMap::new();
    for &(_, note) in &notes {
        let state = note.note_block_state().unwrap();
        let key = (
            state.properties["instrument"].to_string(),
            state.properties["note"].to_string(),
        );
        *expected.entry(key).or_insert(0) += 1;
    }

    for coarse in 1..=5u32 {
        for wrap in [1usize, 2, 5, 16] {
            for gap in [0u32, 1, 2] {
                let layout = ConveyorLayout::new(
                    notes.iter().copied(),
                    NonZero::new(coarse),
                    Some(NonZero::new(wrap).unwrap()),
                    gap,
                );
                assert!(
                    layout.obeys_coarse(coarse),
                    "folded conveyor violated coarse={coarse} at wrap={wrap}, gap={gap}"
                );
                assert_eq!(layout.size().y, 3);
                assert_eq!(layout.size().z, wrap as u32 + 2);
                let mut got: BTreeMap<(String, String), usize> = BTreeMap::new();
                for pos in layout.size().cartesian_positions() {
                    let state = layout.get_block_or_air(pos);
                    if state.name == "minecraft:note_block" {
                        let key = (
                            state.properties["instrument"].to_string(),
                            state.properties["note"].to_string(),
                        );
                        *got.entry(key).or_insert(0) += 1;
                    }
                }
                assert_eq!(
                    got, expected,
                    "notes changed at coarse={coarse} wrap={wrap} gap={gap}"
                );
            }
        }
    }
}
