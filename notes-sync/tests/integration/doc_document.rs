//! The note CRDT document. Originally derived from icloud-md's tests.

use std::collections::BTreeMap;

use icloud_notes_sync::doc::document::{
    ApplyTextEditOptions, NoteDocument, ReplicaEntry, RunCoord, Splice, TextRun, apply_formatting_op, apply_text_edit,
    build_initial_note_document, compute_splice, compute_splices, encode_note_document, note_document_round_trips,
    parse_note_document, repair_replica_order, replicas_in_order, run_is_sentinel, validate_document_invariants,
};
use icloud_notes_sync::doc::proto::topotext::{self, AttachmentInfo, AttributeRun, ParagraphStyle};
use icloud_notes_sync::doc::proto::{Message, versioned_document};
use icloud_notes_sync::doc::text::{compress_note_document, decode_note_body_text};
use icloud_notes_sync::js::{len16, slice16};

const REPLICA_A: [u8; 16] = [0xaa; 16];
const REPLICA_B: [u8; 16] = [0xbb; 16];

fn run(replica: u32, clock: u32, length: u32, anchor: (u32, u32), sequence: &[u32]) -> TextRun {
    TextRun {
        coord: RunCoord { replica, clock },
        length,
        anchor: RunCoord {
            replica: anchor.0,
            clock: anchor.1,
        },
        tombstone: false,
        sequence: sequence.to_vec(),
    }
}

fn sentinel() -> TextRun {
    run(0, 0xffff_ffff, 0, (0, 0xffff_ffff), &[])
}

fn opts(replica_id: [u8; 16]) -> ApplyTextEditOptions {
    ApplyTextEditOptions { replica_id }
}

fn make_document(text: &str, runs: Vec<TextRun>, replica_clocks: &[u32]) -> NoteDocument {
    let mut all = vec![run(0, 0, 0, (0, 0), &[1])];
    all.extend(runs);
    all.push(sentinel());
    let mut replicas = vec![ReplicaEntry {
        id: REPLICA_A.to_vec(),
        counters: vec![replica_clocks.first().copied().unwrap_or(0), 1],
    }];
    for &clock in &replica_clocks[1..] {
        replicas.push(ReplicaEntry {
            id: REPLICA_B.to_vec(),
            counters: vec![clock, 1],
        });
    }
    NoteDocument {
        root_serialization_version: 0,
        version_serialization_version: 0,
        minimum_supported_version: 0,
        text: text.into(),
        runs: all,
        replicas,
        attribute_runs: vec![AttributeRun::with_length(len16(text) as u32)],
    }
}

fn simple_document(text: &str) -> NoteDocument {
    let len = len16(text) as u32;
    make_document(text, vec![run(1, 0, len, (1, 0), &[2])], &[len])
}

fn visible_text(doc: &NoteDocument) -> String {
    let mut position = 0usize;
    let mut out = String::new();
    for r in &doc.runs {
        if r.tombstone || r.coord.clock == 0xffff_ffff {
            continue;
        }
        out += &slice16(&doc.text, position, position + r.length as usize);
        position += r.length as usize;
    }
    out
}

fn reencode_and_decode(doc: &NoteDocument) -> String {
    decode_note_body_text(&compress_note_document(&encode_note_document(doc).unwrap())).unwrap()
}

fn splice(start: usize, delete_length: usize, insert_text: &str) -> Splice {
    Splice {
        start,
        delete_length,
        insert_text: insert_text.into(),
    }
}

fn sequences_of(doc: &NoteDocument) -> Vec<Vec<u32>> {
    doc.runs.iter().map(|r| r.sequence.clone()).collect()
}

#[test]
fn parse_encode_round_trips_a_synthetic_document_byte_for_byte() {
    let original = encode_note_document(&simple_document("Grocery list\nEggs\n")).unwrap();
    assert!(note_document_round_trips(&original));
    let reparsed = parse_note_document(&original).unwrap();
    assert_eq!(reparsed.text, "Grocery list\nEggs\n");
    assert_eq!(reparsed.runs.len(), 3);
    assert_eq!(reparsed.replicas.len(), 1);
    assert_eq!(reparsed.attribute_runs.len(), 1);
    assert_eq!(reparsed.attribute_runs[0].len(), 18);
}

#[test]
fn parsed_document_decodes_to_the_same_text_note_text_sees() {
    assert_eq!(reencode_and_decode(&simple_document("Hello\nWorld")), "Hello\nWorld");
}

#[test]
fn appending_with_our_own_replica_extends_our_trailing_run_without_adding_a_run() {
    let mut doc = simple_document("Hello");
    let before = doc.runs.len();
    assert!(apply_text_edit(&mut doc, "Hello there", &opts(REPLICA_A)).unwrap());
    assert_eq!(doc.text, "Hello there");
    assert_eq!(doc.runs.len(), before);
    assert_eq!(doc.replicas.len(), 1);
    assert_eq!(doc.replicas[0].counters[0], 11);
    assert_eq!(doc.replicas[0].counters[1], 1);
    assert_eq!(doc.attribute_runs.len(), 1);
    assert_eq!(doc.attribute_runs[0].len(), 11);
    assert_eq!(visible_text(&doc), "Hello there");
    assert_eq!(reencode_and_decode(&doc), "Hello there");
}

#[test]
fn appending_as_a_new_replica_adds_a_replica_entry_and_a_new_run() {
    let mut doc = simple_document("Hello");
    assert!(apply_text_edit(&mut doc, "Hello!", &opts(REPLICA_B)).unwrap());
    assert_eq!(doc.replicas.len(), 2);
    assert_eq!(doc.replicas[1].counters, vec![6, 1]);
    let inserted = &doc.runs[doc.runs.len() - 2];
    assert_eq!(inserted.coord, RunCoord { replica: 2, clock: 5 });
    assert_eq!(inserted.length, 1);
    assert_eq!(visible_text(&doc), "Hello!");
    assert_eq!(reencode_and_decode(&doc), "Hello!");
    validate_document_invariants(&doc).unwrap();
}

/// A replica's UUID and its clock.
type Author = (Vec<u8>, u32);

/// Each run's length, and who wrote and who styled it.
fn authors(doc: &NoteDocument) -> Vec<(u32, [Author; 2])> {
    let author = |at: RunCoord| match at.replica {
        0 => (Vec::new(), at.clock),
        n => (doc.replicas[n as usize - 1].id.clone(), at.clock),
    };
    let runs = doc.runs.iter();
    runs.map(|r| (r.length, [author(r.coord), author(r.anchor)])).collect()
}

#[test]
fn a_replica_that_sorts_first_is_put_first_and_every_run_keeps_its_author() {
    const FIRST: [u8; 16] = [0x12; 16];
    for edited in ["Hello!", "Hell", "Say Hello"] {
        let mut doc = simple_document("Hello");
        assert!(apply_text_edit(&mut doc, edited, &opts(FIRST)).unwrap());
        assert_eq!(doc.replicas[0].id, FIRST, "{edited}");
        assert_eq!(doc.replicas[1].id, REPLICA_A, "{edited}");
        let by_a = authors(&doc)
            .into_iter()
            .filter(|(_, [writer, _])| writer.0 == REPLICA_A);
        let kept: u32 = by_a.map(|(length, _)| length).sum();
        assert_eq!(kept, 5, "{edited}: the characters of the note stay its writer's");
        assert_eq!(reencode_and_decode(&doc), edited);
        validate_document_invariants(&doc).unwrap();
    }
    let mut doc = simple_document("Hello");
    apply_formatting_op(&mut doc, &[(0, 2)], &FIRST).unwrap();
    assert_eq!(doc.replicas[0].id, FIRST);
    assert_eq!((doc.runs[1].coord.replica, doc.runs[1].anchor.replica), (2, 1));
    validate_document_invariants(&doc).unwrap();
}

/// `doc` edited as versions up to 0.21 did: a new replica's entry goes last.
fn edited_out_of_order(doc: &mut NoteDocument, text: &str, replica: [u8; 16]) {
    // Stands for the replica through the edit, and sorts last.
    const LAST: [u8; 16] = [0xff; 16];
    apply_text_edit(doc, text, &opts(LAST)).unwrap();
    let entry = doc.replicas.last_mut().unwrap();
    assert_eq!(entry.id, LAST);
    entry.id = replica.to_vec();
}

/// The characters a device has: who wrote each, and what it is (`None` once
/// it is deleted).
type Held = BTreeMap<Author, Option<u16>>;

/// What an Apple device takes `doc` for: a replica number is a place in the
/// sorted table.
fn as_apple_reads(doc: &NoteDocument) -> Held {
    let mut doc = doc.clone();
    doc.replicas.sort_by(|a, b| a.id.cmp(&b.id));
    as_written(&doc)
}

/// What `doc` says: a replica number is a place in its own table.
fn as_written(doc: &NoteDocument) -> Held {
    let mut text = doc.text.encode_utf16();
    let mut held = Held::new();
    for (run, (length, [(writer, clock), _])) in doc.runs.iter().zip(authors(doc)) {
        for character in (clock..).take(length as usize) {
            let unit = (!run.tombstone).then(|| text.next().unwrap());
            assert_eq!(
                held.insert((writer.clone(), character), unit),
                None,
                "one name, one character"
            );
        }
    }
    held
}

/// How many characters a device holding `held` shows after taking in `doc`.
fn shown_after_merging(mut held: Held, doc: &NoteDocument) -> usize {
    for (name, unit) in as_apple_reads(doc) {
        let mine = held.entry(name).or_insert(unit);
        *mine = mine.and(unit);
    }
    held.values().flatten().count()
}

/// A faithful start-ID / RGA graph model of Apple's `TTMergeableString`:
/// incoming substrings are visited in descending `(clock, replica)` sibling
/// order and matched to existing local substrings by start `TopoID`. A piece
/// that starts inside an unsplit local run misses lookup, creates a duplicate
/// node, and fails `[self check:]` with `TopoText Code=-2`.
#[derive(Clone)]
struct MergeNode {
    replica: Vec<u8>,
    clock: u32,
    length: u32,
    tombstone: bool,
    anchor: (u32, Vec<u8>),
    children: Vec<usize>,
}

#[derive(Clone)]
struct MergeGraph {
    nodes: Vec<MergeNode>,
}

impl MergeGraph {
    fn from_doc(doc: &NoteDocument, apple_reads: bool) -> Self {
        let mut doc = doc.clone();
        if apple_reads {
            doc.replicas.sort_by(|a, b| a.id.cmp(&b.id));
        }
        let replica_of = |n: u32| match n {
            0 => Vec::new(),
            i => doc.replicas[i as usize - 1].id.clone(),
        };
        let nodes = doc
            .runs
            .iter()
            .map(|r| MergeNode {
                replica: replica_of(r.coord.replica),
                clock: r.coord.clock,
                length: r.length,
                tombstone: r.tombstone,
                anchor: (r.anchor.clock, replica_of(r.anchor.replica)),
                children: r.sequence.iter().map(|&c| c as usize).collect(),
            })
            .collect();
        Self { nodes }
    }

    fn ordered_nodes(&self) -> Vec<usize> {
        // Topological order honoring RGA descending `(clock, replica)` sibling priority.
        let n = self.nodes.len();
        let mut indegree = vec![0usize; n];
        for node in &self.nodes {
            for &c in &node.children {
                indegree[c] += 1;
            }
        }
        let mut ready: Vec<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
        let mut order = Vec::with_capacity(n);
        while !ready.is_empty() {
            ready.sort_by(|&a, &b| {
                let na = &self.nodes[a];
                let nb = &self.nodes[b];
                // Start first, end last, otherwise descending (clock, replica) as RGA visits siblings.
                let rank = |node: &MergeNode| {
                    if node.replica.is_empty() && node.clock == 0 {
                        0u8
                    } else if node.replica.is_empty() && node.clock == 0xffff_ffff {
                        2u8
                    } else {
                        1u8
                    }
                };
                rank(na)
                    .cmp(&rank(nb))
                    .then_with(|| nb.clock.cmp(&na.clock))
                    .then_with(|| nb.replica.cmp(&na.replica))
            });
            let u = ready.remove(0);
            order.push(u);
            for &v in &self.nodes[u].children {
                indegree[v] -= 1;
                if indegree[v] == 0 {
                    ready.push(v);
                }
            }
        }
        order
    }

    fn merge(&mut self, incoming: &MergeGraph) -> Result<u32, &'static str> {
        let mut by_start: BTreeMap<(Vec<u8>, u32), usize> = BTreeMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if !node.replica.is_empty() && node.length > 0 {
                by_start.insert((node.replica.clone(), node.clock), i);
            }
        }
        let end_idx = self
            .nodes
            .iter()
            .position(|n| n.replica.is_empty() && n.clock == 0xffff_ffff)
            .unwrap();
        let mut mapped: Vec<(usize, usize)> = vec![(0, 0); incoming.nodes.len()];
        for u in incoming.ordered_nodes() {
            let inc = &incoming.nodes[u];
            if inc.replica.is_empty() {
                mapped[u] = if inc.clock == 0 { (0, 0) } else { (end_idx, end_idx) };
                continue;
            }
            let mut cur_clock = inc.clock;
            let mut rem = inc.length;
            let mut first: Option<usize> = None;
            let mut last: Option<usize> = None;
            while rem > 0 {
                let idx = if let Some(&found) = by_start.get(&(inc.replica.clone(), cur_clock)) {
                    if self.nodes[found].length > rem {
                        let tail_clock = cur_clock + rem;
                        let tail_len = self.nodes[found].length - rem;
                        let tail_idx = self.nodes.len();
                        let tail = MergeNode {
                            replica: self.nodes[found].replica.clone(),
                            clock: tail_clock,
                            length: tail_len,
                            tombstone: self.nodes[found].tombstone,
                            anchor: self.nodes[found].anchor.clone(),
                            children: std::mem::replace(&mut self.nodes[found].children, vec![tail_idx]),
                        };
                        self.nodes[found].length = rem;
                        self.nodes.push(tail);
                        by_start.insert((inc.replica.clone(), tail_clock), tail_idx);
                    }
                    let node = &mut self.nodes[found];
                    if inc.anchor > node.anchor || (inc.anchor == node.anchor && inc.tombstone) {
                        node.tombstone = inc.tombstone;
                        node.anchor = inc.anchor.clone();
                    }
                    let take = node.length;
                    cur_clock += take;
                    rem -= take;
                    found
                } else {
                    let new_idx = self.nodes.len();
                    self.nodes.push(MergeNode {
                        replica: inc.replica.clone(),
                        clock: cur_clock,
                        length: rem,
                        tombstone: inc.tombstone,
                        anchor: inc.anchor.clone(),
                        children: Vec::new(),
                    });
                    by_start.insert((inc.replica.clone(), cur_clock), new_idx);
                    rem = 0;
                    new_idx
                };
                if first.is_none() {
                    first = Some(idx);
                }
                if let Some(prev) = last
                    && !self.nodes[prev].children.contains(&idx)
                {
                    self.nodes[prev].children.push(idx);
                }
                last = Some(idx);
            }
            mapped[u] = (first.unwrap(), last.unwrap());
        }
        for (u, inc) in incoming.nodes.iter().enumerate() {
            let (_, u_last) = mapped[u];
            for &v in &inc.children {
                let (v_first, _) = mapped[v];
                if u_last != v_first && !self.nodes[u_last].children.contains(&v_first) {
                    self.nodes[u_last].children.push(v_first);
                }
            }
        }
        // Check 1: duplicate character IDs (`TopoText Code=-2`).
        let mut by_rep: BTreeMap<&[u8], Vec<(u32, u32)>> = BTreeMap::new();
        for node in &self.nodes {
            if !node.replica.is_empty() && node.length > 0 {
                by_rep
                    .entry(&node.replica)
                    .or_default()
                    .push((node.clock, node.clock + node.length));
            }
        }
        for spans in by_rep.values_mut() {
            spans.sort_unstable();
            for pair in spans.windows(2) {
                if pair[0].1 > pair[1].0 {
                    return Err("two characters with the same id");
                }
            }
        }
        // Check 2: graph must be acyclic.
        if self.ordered_nodes().len() != self.nodes.len() {
            return Err("graph has a cycle");
        }
        Ok(self
            .nodes
            .iter()
            .filter(|n| !n.replica.is_empty() && !n.tombstone)
            .map(|n| n.length)
            .sum())
    }
}

/// A device shows a repaired note once whatever it had of it: the note
/// before it was out of order, the damaged one as that device reads it, or
/// an earlier damaged one. Sorting the table alone doubled it.
#[test]
fn a_note_left_out_of_order_is_merged_by_every_device_once_it_is_repaired() {
    const OURS: [u8; 16] = [0x12; 16];
    const OTHER: [u8; 16] = [0x66; 16];
    for other_first in [false, true] {
        let mut doc = simple_document("Black lentils, 45 grams");
        let mut devices = vec![as_written(&doc)];
        let mut graphs = vec![MergeGraph::from_doc(&doc, false)];
        if other_first {
            edited_out_of_order(&mut doc, "Black lentils, 45 grams dry", OTHER);
            devices.extend([as_written(&doc), as_apple_reads(&doc)]);
            graphs.extend([MergeGraph::from_doc(&doc, false), MergeGraph::from_doc(&doc, true)]);
        }
        edited_out_of_order(&mut doc, "Lentils, 45 grams, ~150 cooked", OURS);
        devices.extend([as_written(&doc), as_apple_reads(&doc)]);
        graphs.extend([MergeGraph::from_doc(&doc, false), MergeGraph::from_doc(&doc, true)]);
        assert!(!replicas_in_order(&doc));
        let shown = len16(&doc.text);
        assert_eq!(
            shown_after_merging(devices[0].clone(), &doc),
            shown + 23,
            "what went wrong"
        );

        let mut repaired = doc.clone();
        repair_replica_order(&mut repaired, &OURS).unwrap();
        assert!(replicas_in_order(&repaired));
        assert_eq!(
            (&repaired.text, &repaired.attribute_runs),
            (&doc.text, &doc.attribute_runs)
        );
        assert_eq!(reencode_and_decode(&repaired), doc.text);
        let end = repaired.runs.len() as u32 - 1;
        for (i, run) in repaired.runs.iter().enumerate() {
            if !run.tombstone {
                continue;
            }
            assert_eq!(run.sequence.len(), 1);
            let next = run.sequence[0];
            assert!(
                next == end
                    || (next as usize == i + 1
                        && repaired.runs[next as usize].tombstone
                        && repaired.runs[next as usize].coord.replica == run.coord.replica
                        && run.coord.clock + run.length == repaired.runs[next as usize].coord.clock),
                "tombstones only chain to clock-adjacent pieces of the same replica"
            );
        }
        // The next edit does the same on its way.
        let mut edited = doc.clone();
        assert!(apply_text_edit(&mut edited, &format!("{}!", doc.text), &opts(OURS)).unwrap());
        validate_document_invariants(&edited).unwrap();
        for held in devices {
            assert_eq!(shown_after_merging(held.clone(), &repaired), shown);
            assert_eq!(shown_after_merging(held, &edited), shown + 1);
        }
        let repaired_graph = MergeGraph::from_doc(&repaired, true);
        let edited_graph = MergeGraph::from_doc(&edited, true);
        for g in graphs {
            assert_eq!(g.clone().merge(&repaired_graph), Ok(shown as u32));
            assert_eq!(g.clone().merge(&edited_graph), Ok(shown as u32 + 1));
        }

        let again = repaired.clone();
        repair_replica_order(&mut repaired, &OURS).unwrap();
        assert_eq!(repaired, again, "repaired once is repaired");
    }
}

/// Regression test for the start-ID / RGA failure: an Apple device holds an
/// unsplit run `(A, 0..100)` that an out-of-order edit cut into many pieces.
/// Hanging those pieces directly off the origin makes RGA visit higher clocks
/// first and fail with `TopoText Code=-2` ("two characters with the same id");
/// chaining contiguous pieces of the same replica splits `(A, 0..100)` in order.
#[test]
fn repair_chains_cut_pieces_so_an_unsplit_device_merges_without_duplicate_ids() {
    const OURS: [u8; 16] = [0x12; 16];
    let original_text = "alpha bravo charlie delta echo foxtrot golf hotel india juliet";
    let mut doc = simple_document(original_text);
    let device_before = MergeGraph::from_doc(&doc, false);

    // Multiple mid-run edits out of order cut REPLICA_A's single run into pieces.
    edited_out_of_order(
        &mut doc,
        "ALPHA bravo CHARLIE delta ECHO foxtrot GOLF hotel INDIA juliet!",
        OURS,
    );
    assert!(!replicas_in_order(&doc));

    // A device that merged the unsorted doc holds both its unsplit original
    // run and the misread pieces.
    let mut device_after_unsorted = device_before.clone();
    assert!(device_after_unsorted.merge(&MergeGraph::from_doc(&doc, true)).is_ok());

    let mut repaired = doc.clone();
    repair_replica_order(&mut repaired, &OURS).unwrap();
    validate_document_invariants(&repaired).unwrap();

    // Without chaining (hanging every cut piece directly off the origin), RGA
    // visits higher-clock pieces first and hits TopoText Code=-2 on the unsplit device.
    let mut flat = repaired.clone();
    let end = flat.runs.len() as u32 - 1;
    flat.runs[0].sequence = (1..end).collect();
    for r in &mut flat.runs[1..end as usize] {
        r.sequence = vec![end];
    }
    assert_eq!(
        device_before.clone().merge(&MergeGraph::from_doc(&flat, true)),
        Err("two characters with the same id")
    );

    let incoming = MergeGraph::from_doc(&repaired, true);
    let expected = len16(&doc.text) as u32;
    assert_eq!(device_before.clone().merge(&incoming), Ok(expected));
    assert_eq!(device_after_unsorted.clone().merge(&incoming), Ok(expected));
}

/// A replica that inserted text earlier in the note (`4..10` placed before
/// `0..4`) must NOT have `0..4` chained to `4..10` (that would create a cycle
/// when merging with a device holding `4..10 -> 0..4`), while pieces cut from
/// inside `0..4` (`0..1` and `1..4`) still chain `0..1 -> 1..4`.
#[test]
fn repair_does_not_chain_reversed_same_replica_edits() {
    const OURS: [u8; 16] = [0x12; 16];
    let mut doc = make_document(
        "world!hell",
        vec![run(1, 4, 6, (1, 0), &[2]), run(1, 0, 4, (1, 0), &[3])],
        &[10],
    );
    let device_before = MergeGraph::from_doc(&doc, false);
    // Cut inside 0..4 ("hell" -> "hXll") out of order.
    edited_out_of_order(&mut doc, "world!hXll", OURS);
    assert!(!replicas_in_order(&doc));

    let mut repaired = doc.clone();
    repair_replica_order(&mut repaired, &OURS).unwrap();
    validate_document_invariants(&repaired).unwrap();

    let incoming = MergeGraph::from_doc(&repaired, true);
    let expected = len16(&doc.text) as u32;
    assert_eq!(device_before.clone().merge(&incoming), Ok(expected));
    // Also merges cleanly against a device that replaced its local note with the misread view.
    let device_misread = MergeGraph::from_doc(&doc, true);
    assert_eq!(device_misread.clone().merge(&incoming), Ok(expected));
}

/// Overlapping clock ranges between true and misread replicas (`falseCom`)
/// stay split at every boundary across all readings and merge cleanly.
#[test]
fn repair_splits_and_merges_overlapping_misread_ranges() {
    const OURS: [u8; 16] = [0x12; 16];
    let mut doc = make_document(
        "abcdefghijKLMNOPQRST",
        vec![run(1, 0, 10, (1, 0), &[2]), run(2, 0, 10, (2, 0), &[3])],
        &[10, 10],
    );
    let device_before = MergeGraph::from_doc(&doc, false);
    // Out-of-order edit shifts replica indices so REPLICA_A (0..10) and
    // REPLICA_B (0..10) overlap under the sorted reading.
    edited_out_of_order(&mut doc, "abcXYZghijKLM123QRST", OURS);
    assert!(!replicas_in_order(&doc));

    let mut repaired = doc.clone();
    repair_replica_order(&mut repaired, &OURS).unwrap();
    validate_document_invariants(&repaired).unwrap();
    let incoming = MergeGraph::from_doc(&repaired, true);
    let expected = len16(&doc.text) as u32;
    assert_eq!(device_before.clone().merge(&incoming), Ok(expected));
    assert_eq!(MergeGraph::from_doc(&doc, true).merge(&incoming), Ok(expected));
}

#[test]
fn repair_raises_style_clock_past_replica_table_counters() {
    const OURS: [u8; 16] = [0x12; 16];
    let mut doc = simple_document("Hello world");
    doc.replicas[0].counters[1] = 500;
    edited_out_of_order(&mut doc, "Hello!", OURS);
    // Simulate an existing replica whose table counter[1] exceeds every run's anchor.
    doc.replicas[0].counters[1] = 500;
    repair_replica_order(&mut doc, &OURS).unwrap();
    let min_tombstone_clock = doc
        .runs
        .iter()
        .filter(|r| r.tombstone)
        .map(|r| r.anchor.clock)
        .min()
        .unwrap();
    assert!(min_tombstone_clock > 500, "got {min_tombstone_clock}");
}

#[test]
fn a_note_out_of_order_with_no_text_left_is_repaired() {
    let mut doc = simple_document("Hello");
    edited_out_of_order(&mut doc, "", [0x12; 16]);
    let held = as_apple_reads(&doc);
    repair_replica_order(&mut doc, &[0x12; 16]).unwrap();
    assert_eq!((doc.text.as_str(), shown_after_merging(held, &doc)), ("", 0));
    assert_eq!(reencode_and_decode(&doc), "");
}

#[test]
fn mid_text_insertion_splits_the_containing_run() {
    let mut doc = simple_document("Hello world");
    assert!(apply_text_edit(&mut doc, "Hello brave world", &opts(REPLICA_B)).unwrap());
    assert_eq!(doc.text, "Hello brave world");
    assert_eq!(visible_text(&doc), "Hello brave world");
    let content: Vec<(u32, u32, u32)> = doc
        .runs
        .iter()
        .filter(|r| r.length > 0)
        .map(|r| (r.coord.replica, r.coord.clock, r.length))
        .collect();
    assert_eq!(content, vec![(1, 0, 6), (2, 11, 6), (1, 6, 5)]);
    assert_eq!(reencode_and_decode(&doc), "Hello brave world");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn deletion_tombstones_the_removed_range_instead_of_dropping_it() {
    let mut doc = simple_document("Hello brave world");
    assert!(apply_text_edit(&mut doc, "Hello world", &opts(REPLICA_B)).unwrap());
    assert_eq!(doc.text, "Hello world");
    assert_eq!(visible_text(&doc), "Hello world");
    let tombstones: Vec<&TextRun> = doc.runs.iter().filter(|r| r.tombstone).collect();
    assert_eq!(tombstones.len(), 1);
    assert_eq!(tombstones[0].length, 6);
    assert_eq!(tombstones[0].coord.clock, 6);
    assert_eq!(tombstones[0].anchor, RunCoord { replica: 2, clock: 8 });
    assert_eq!(doc.replicas.len(), 2);
    assert_eq!(doc.replicas[1].counters, vec![17, 9]);
    assert_eq!(reencode_and_decode(&doc), "Hello world");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn deletion_spanning_multiple_runs_tombstones_each_covered_piece() {
    let mut doc = make_document(
        "aaabbbccc",
        vec![
            run(1, 0, 3, (1, 0), &[2]),
            run(2, 0, 3, (2, 0), &[3]),
            run(1, 3, 3, (1, 0), &[4]),
        ],
        &[6, 3],
    );
    assert!(apply_text_edit(&mut doc, "aacc", &opts(REPLICA_A)).unwrap());
    assert_eq!(visible_text(&doc), "aacc");
    let tombstoned: Vec<&TextRun> = doc.runs.iter().filter(|r| r.tombstone).collect();
    assert_eq!(tombstoned.len(), 3);
    assert_eq!(tombstoned.iter().map(|r| r.length).sum::<u32>(), 5);
    assert_eq!(reencode_and_decode(&doc), "aacc");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn replacing_text_mid_note_tombstones_the_old_range_and_inserts_at_the_same_spot() {
    let mut doc = simple_document("The quick brown fox");
    assert!(apply_text_edit(&mut doc, "The slow brown fox", &opts(REPLICA_B)).unwrap());
    assert_eq!(visible_text(&doc), "The slow brown fox");
    assert_eq!(reencode_and_decode(&doc), "The slow brown fox");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn edits_never_split_a_surrogate_pair() {
    let mut doc = simple_document("ab\u{1f600}cd");
    assert!(apply_text_edit(&mut doc, "ab\u{1f601}cd", &opts(REPLICA_B)).unwrap());
    assert_eq!(doc.text, "ab\u{1f601}cd");
    assert_eq!(visible_text(&doc), "ab\u{1f601}cd");
    assert_eq!(reencode_and_decode(&doc), "ab\u{1f601}cd");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn unchanged_text_is_a_no_op() {
    let mut doc = simple_document("same");
    let before = encode_note_document(&doc).unwrap();
    assert!(!apply_text_edit(&mut doc, "same", &opts(REPLICA_B)).unwrap());
    assert_eq!(encode_note_document(&doc).unwrap(), before);
}

#[test]
fn consecutive_pushes_from_the_same_replica_keep_extending_the_same_run() {
    let mut doc = simple_document("v1");
    apply_text_edit(&mut doc, "v1 v2", &opts(REPLICA_B)).unwrap();
    let after_first = doc.runs.len();
    apply_text_edit(&mut doc, "v1 v2 v3", &opts(REPLICA_B)).unwrap();
    assert_eq!(doc.runs.len(), after_first);
    assert_eq!(visible_text(&doc), "v1 v2 v3");
    assert_eq!(doc.replicas.len(), 2);
    assert_eq!(reencode_and_decode(&doc), "v1 v2 v3");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn a_document_missing_its_replica_clock_table_is_refused() {
    let inner = topotext::String {
        string: Some("hi".into()),
        ..Default::default()
    };
    let raw = versioned_document::Document {
        version: vec![versioned_document::Version {
            minimum_supported_version: Some(0),
            data: Some(inner.encode().unwrap()),
            ..Default::default()
        }],
        ..Default::default()
    }
    .encode()
    .unwrap();
    let err = parse_note_document(&raw).unwrap_err().to_string();
    assert!(err.contains("missing its replica clock table"), "{err}");
    assert!(!note_document_round_trips(&raw));
}

#[test]
fn a_note_with_only_known_fields_round_trips() {
    let doc = simple_document("hi");
    assert!(note_document_round_trips(&encode_note_document(&doc).unwrap()));
}

#[test]
fn invariant_validation_rejects_run_lengths_that_disagree_with_the_text() {
    let mut doc = simple_document("hello");
    doc.text = "hello!".into();
    let err = validate_document_invariants(&doc).unwrap_err().to_string();
    assert!(err.contains("do not match note text length"), "{err}");
}

#[test]
fn invariant_validation_rejects_clocks_past_the_replica_counter() {
    let mut doc = simple_document("hello");
    doc.replicas[0].counters[0] = 3;
    let err = validate_document_invariants(&doc).unwrap_err().to_string();
    assert!(err.contains("exceed replica"), "{err}");
}

#[test]
fn editing_a_linear_document_keeps_its_child_edges_a_chain() {
    let mut doc = simple_document("Hello world");
    apply_text_edit(&mut doc, "Hello brave world", &opts(REPLICA_B)).unwrap();
    let sequences: Vec<Vec<u32>> = doc
        .runs
        .iter()
        .filter(|r| r.coord.clock != 0xffff_ffff)
        .map(|r| r.sequence.clone())
        .collect();
    let chain: Vec<Vec<u32>> = (0..sequences.len()).map(|i| vec![i as u32 + 1]).collect();
    assert_eq!(sequences, chain);
}

fn branched_document() -> NoteDocument {
    make_document(
        "aaabbbccc",
        vec![
            run(1, 0, 3, (1, 0), &[2, 3]),
            run(2, 0, 3, (2, 0), &[4]),
            run(1, 3, 3, (1, 0), &[4]),
        ],
        &[6, 3],
    )
}

#[test]
fn a_deletion_inside_one_branch_preserves_the_other_branch_edges() {
    let mut doc = branched_document();
    assert!(apply_text_edit(&mut doc, "aaabbccc", &opts(REPLICA_A)).unwrap());
    assert_eq!(visible_text(&doc), "aaabbccc");
    assert_eq!(reencode_and_decode(&doc), "aaabbccc");
    validate_document_invariants(&doc).unwrap();
    assert_eq!(
        sequences_of(&doc),
        vec![vec![1], vec![2, 4], vec![3], vec![5], vec![5], vec![]]
    );
    assert_eq!(
        doc.runs.iter().map(|r| r.tombstone).collect::<Vec<_>>(),
        vec![false, false, false, true, false, false]
    );
    assert_eq!(doc.runs[3].anchor, RunCoord { replica: 1, clock: 8 });
}

#[test]
fn an_insert_between_branches_follows_apples_edge_splice_rule() {
    let mut doc = branched_document();
    assert!(apply_text_edit(&mut doc, "aaabbbXXccc", &opts(REPLICA_A)).unwrap());
    assert_eq!(visible_text(&doc), "aaabbbXXccc");
    assert_eq!(reencode_and_decode(&doc), "aaabbbXXccc");
    validate_document_invariants(&doc).unwrap();
    assert_eq!(
        sequences_of(&doc),
        vec![vec![1], vec![2, 4], vec![3], vec![5], vec![5], vec![]]
    );
    assert_eq!(doc.runs[3].coord, RunCoord { replica: 1, clock: 6 });
    assert_eq!(doc.runs[3].length, 2);
}

#[test]
fn a_formatting_op_that_splits_a_branch_node_keeps_both_branch_edges_on_the_tail_piece() {
    let mut doc = branched_document();
    apply_formatting_op(&mut doc, &[(1, 2)], &REPLICA_A).unwrap();
    validate_document_invariants(&doc).unwrap();
    assert_eq!(
        sequences_of(&doc),
        vec![vec![1], vec![2], vec![3], vec![4, 5], vec![6], vec![6], vec![]]
    );
    assert_eq!(doc.runs[2].anchor, RunCoord { replica: 1, clock: 1 });
    assert_eq!(reencode_and_decode(&doc), "aaabbbccc");
}

#[test]
fn validate_document_invariants_rejects_graphs_the_surgery_could_never_produce() {
    let mut backward = simple_document("hello");
    backward.runs[1].sequence = vec![0];
    assert!(
        validate_document_invariants(&backward)
            .unwrap_err()
            .to_string()
            .contains("child edge to 0")
    );

    let mut out_of_range = simple_document("hello");
    out_of_range.runs[1].sequence = vec![9];
    assert!(
        validate_document_invariants(&out_of_range)
            .unwrap_err()
            .to_string()
            .contains("child edge to 9")
    );

    let mut dangling = simple_document("hello");
    dangling.runs[1].sequence = vec![];
    assert!(
        validate_document_invariants(&dangling)
            .unwrap_err()
            .to_string()
            .contains("no child edge")
    );
}

#[test]
fn structural_edits_advance_the_event_counter_and_the_sentinel_never_gets_a_sequence() {
    let mut doc = simple_document("Hello brave world");
    assert_eq!(doc.replicas[0].counters[1], 1);
    apply_text_edit(&mut doc, "Hello world", &opts(REPLICA_A)).unwrap();
    assert_eq!(doc.replicas[0].counters[1], 9);
    assert!(doc.runs.last().unwrap().sequence.is_empty());
}

#[test]
fn compute_splice_finds_minimal_edits() {
    assert_eq!(compute_splice("abc", "abXc"), splice(2, 0, "X"));
    assert_eq!(compute_splice("abc", "ac"), splice(1, 1, ""));
    assert_eq!(compute_splice("abc", "aXc"), splice(1, 1, "X"));
    assert_eq!(compute_splice("abc", "abc def"), splice(3, 0, " def"));
    assert_eq!(compute_splice("", "new"), splice(0, 0, "new"));
}

#[test]
fn compute_splices_keeps_separated_edits_as_separate_hunks() {
    assert_eq!(compute_splices("same", "same"), vec![]);
    assert_eq!(compute_splices("abc def", "abc XX def"), vec![splice(4, 0, "XX ")]);
    assert_eq!(
        compute_splices("one\ntwo\nthree\n", "one EDIT\ntwo\nthree, EDITED\n"),
        vec![splice(3, 0, " EDIT"), splice(13, 0, ", EDITED")]
    );
}

#[test]
fn compute_splices_mid_document_insert_plus_trailing_newline_stays_two_small_hunks() {
    let remote = "p2 bravo dev-E1\n\np3 charlie\ntyped-on-device tail";
    let local = "p2 bravo EDIT-E1 dev-E1\n\np3 charlie\ntyped-on-device tail\n";
    assert_eq!(
        compute_splices(remote, local),
        vec![splice(9, 0, "EDIT-E1 "), splice(len16(remote), 0, "\n")]
    );
}

/// Two changed lines next to each other are one hunk: each line is
/// tightened on its own, so the text between their changes (an embed here)
/// is not deleted and typed again. (Found by `roundtrip_property`: two
/// lines' trailing spaces trimmed around an attachment refused the push.)
#[test]
fn compute_splices_tightens_each_of_two_changed_lines_next_to_each_other() {
    assert_eq!(
        compute_splices("a \n\u{fffc}b ", "a\n\u{fffc}b"),
        vec![splice(1, 1, ""), splice(5, 1, "")]
    );
    assert_eq!(
        compute_splices("one\ntwo\n", "one!\ntwo!\n"),
        vec![splice(3, 0, "!"), splice(7, 0, "!")]
    );
}

/// Lines are matched without their trailing whitespace (which push trims):
/// a list item that only lost a trailing space is the same line, not one
/// deleted and typed again because an empty line matched first, which made
/// a dash list item a bullet one. Found by `roundtrip_property`.
#[test]
fn compute_splices_matches_a_line_that_only_lost_its_trailing_space() {
    assert_eq!(
        compute_splices("[\n\n> \n\nRemote ", "[\n>\n\nRemote"),
        vec![splice(2, 1, ""), splice(4, 1, ""), splice(13, 1, "")]
    );
}

/// A line that loses a trailing space as a line is added in front of it is
/// one replacement: what the two have in common is kept, not typed again
/// (losing what Markdown doesn't show of it, a list item's dash, a code
/// line's bold). Found by `roundtrip_property`.
#[test]
fn compute_splices_keeps_the_characters_a_replacement_leaves_in_place() {
    let splices = compute_splices("x\n\\ ", "x\n-\\\n\\");
    let deleted: usize = splices.iter().map(|s| s.delete_length).sum();
    assert_eq!(deleted, 1, "{splices:?}");
    let mut doc = simple_document("x\n\\ ");
    apply_text_edit(&mut doc, "x\n-\\\n\\", &opts(REPLICA_A)).unwrap();
    assert_eq!(doc.text, "x\n-\\\n\\");
    // Astral characters are diffed whole, never split.
    let splices = compute_splices("😀a ", "b😀a");
    let mut text: Vec<u16> = "😀a ".encode_utf16().collect();
    for s in splices.iter().rev() {
        text.splice(s.start..s.start + s.delete_length, s.insert_text.encode_utf16());
    }
    assert_eq!(String::from_utf16(&text).unwrap(), "b😀a");
    assert!(splices.iter().all(|s| !s.insert_text.contains('\u{fffd}')));
}

#[test]
fn a_multi_hunk_edit_never_re_authors_another_replicas_text_between_the_hunks() {
    let mut doc = make_document(
        "alpha\n\nmid\nbravo-device",
        vec![run(1, 0, 11, (1, 0), &[2]), run(2, 0, 12, (2, 0), &[3])],
        &[11, 12],
    );
    assert!(apply_text_edit(&mut doc, "alpha EDIT\n\nmid\nbravo-device\n", &opts(REPLICA_A)).unwrap());
    let foreign: Vec<&TextRun> = doc.runs.iter().filter(|r| r.coord.replica == 2).collect();
    assert_eq!(foreign.len(), 1);
    assert_eq!(foreign[0].coord, RunCoord { replica: 2, clock: 0 });
    assert_eq!(foreign[0].length, 12);
    assert_eq!(foreign[0].anchor, RunCoord { replica: 2, clock: 0 });
    assert!(!foreign[0].tombstone);
    assert!(!doc.runs.iter().any(|r| r.tombstone));
    let inserted: u32 = doc
        .runs
        .iter()
        .filter(|r| r.coord.replica == 1 && r.coord.clock >= 11)
        .map(|r| r.length)
        .sum();
    assert_eq!(inserted, 6);
    assert_eq!(visible_text(&doc), "alpha EDIT\n\nmid\nbravo-device\n");
    assert_eq!(reencode_and_decode(&doc), "alpha EDIT\n\nmid\nbravo-device\n");
}

#[test]
fn multi_hunk_deletions_consume_a_single_formatting_op() {
    let mut doc = simple_document("aa bb\nmid\ncc dd\n");
    assert!(apply_text_edit(&mut doc, "aa\nmid\ncc\n", &opts(REPLICA_A)).unwrap());
    let tombstones: Vec<&TextRun> = doc.runs.iter().filter(|r| r.tombstone).collect();
    assert_eq!(tombstones.len(), 2);
    for t in tombstones {
        assert_eq!(t.anchor, RunCoord { replica: 1, clock: 8 });
    }
    assert_eq!(doc.replicas[0].counters[1], 9);
    assert_eq!(visible_text(&doc), "aa\nmid\ncc\n");
}

fn restyled_document() -> NoteDocument {
    let mut doc = make_document(
        "Hellobrave ",
        vec![run(1, 0, 5, (1, 0), &[2]), run(2, 0, 6, (2, 80), &[3])],
        &[5, 6],
    );
    doc.replicas[0].counters[1] = 5;
    doc.replicas[1].counters[1] = 81;
    doc
}

#[test]
fn deleting_text_another_replica_restyled_stamps_past_that_replicas_higher_style_clock() {
    let mut doc = restyled_document();
    assert!(apply_text_edit(&mut doc, "Hello", &opts(REPLICA_A)).unwrap());
    let tombstones: Vec<&TextRun> = doc.runs.iter().filter(|r| r.tombstone).collect();
    assert_eq!(tombstones.len(), 1);
    assert_eq!(tombstones[0].anchor, RunCoord { replica: 1, clock: 88 });
    assert_eq!(doc.replicas[0].counters[1], 89);
    assert_eq!(visible_text(&doc), "Hello");
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn a_formatting_op_restamps_past_another_replicas_higher_style_clock() {
    let mut doc = restyled_document();
    apply_formatting_op(&mut doc, &[(5, 11)], &REPLICA_A).unwrap();
    let restamped = doc.runs.iter().find(|r| r.coord.replica == 2).unwrap();
    assert_eq!(restamped.anchor, RunCoord { replica: 1, clock: 81 });
    assert_eq!(doc.replicas[0].counters[1], 82);
    validate_document_invariants(&doc).unwrap();
}

#[test]
fn build_initial_note_document_builds_a_first_save_document() {
    let doc = build_initial_note_document("Grocery list\nEggs\nMilk\n", &[7; 16]).unwrap();
    validate_document_invariants(&doc).unwrap();
    assert_eq!(doc.text, "Grocery list\nEggs\nMilk\n");
    assert_eq!(doc.replicas.len(), 1);
    assert_eq!(doc.replicas[0].counters, vec![len16(&doc.text) as u32, 1]);
    assert_eq!(doc.runs.len(), 3);
    assert_eq!(doc.runs[1].coord.replica, 1);
    assert_eq!(doc.runs[1].length as usize, len16(&doc.text));
    assert!(run_is_sentinel(&doc.runs[2]));
    let reparsed = parse_note_document(&encode_note_document(&doc).unwrap()).unwrap();
    assert_eq!(reparsed.text, "Grocery list\nEggs\nMilk\n");
}

#[test]
fn build_initial_note_document_output_survives_the_round_trip_gate() {
    let doc = build_initial_note_document("One line\n", &[3; 16]).unwrap();
    assert!(note_document_round_trips(&encode_note_document(&doc).unwrap()));
}

#[test]
fn build_initial_note_document_refuses_empty_text() {
    let err = build_initial_note_document("", &[0; 16]).unwrap_err().to_string();
    assert!(err.contains("refusing to create an empty document"), "{err}");
}

#[test]
fn a_built_document_accepts_a_follow_up_apply_text_edit() {
    let replica = [9u8; 16];
    let mut doc = build_initial_note_document("Title\nBody\n", &replica).unwrap();
    assert!(apply_text_edit(&mut doc, "Title\nBody with more\n", &opts(replica)).unwrap());
    validate_document_invariants(&doc).unwrap();
    assert_eq!(
        parse_note_document(&encode_note_document(&doc).unwrap()).unwrap().text,
        "Title\nBody with more\n"
    );
}

// --- the attachmentInfo-run insertion guard -----------------------------------

fn attachment_run(id: &str, uti: &str, style: Option<u32>) -> AttributeRun {
    AttributeRun {
        length: Some(1),
        paragraph_style: style.map(|s| ParagraphStyle {
            style: Some(s),
            ..Default::default()
        }),
        attachment_info: Some(AttachmentInfo {
            attachment_identifier: Some(id.into()),
            type_uti: Some(uti.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn inserting_right_after_an_embed_never_grows_its_attachment_info_run() {
    let mut doc = simple_document("a\u{fffc}b");
    doc.attribute_runs = vec![
        AttributeRun::with_length(1),
        attachment_run("A-1", "public.jpeg", Some(3)),
        AttributeRun::with_length(1),
    ];
    assert!(apply_text_edit(&mut doc, "a\u{fffc}Xb", &opts(REPLICA_A)).unwrap());
    validate_document_invariants(&doc).unwrap();
    assert_eq!(doc.attribute_runs.len(), 4);
    assert_eq!(doc.attribute_runs[1].len(), 1);
    assert_eq!(
        doc.attribute_runs[1]
            .attachment_info
            .as_ref()
            .unwrap()
            .attachment_identifier
            .as_deref(),
        Some("A-1")
    );
    assert_eq!(doc.attribute_runs[2].len(), 1);
    assert!(doc.attribute_runs[2].attachment_info.is_none());
    assert_eq!(doc.attribute_runs[2].paragraph_style.as_ref().unwrap().style, Some(3));
    assert_eq!(reencode_and_decode(&doc), "a\u{fffc}Xb");
}

#[test]
fn inserting_at_position_0_before_a_leading_embed_keeps_its_run_first_class() {
    let mut doc = simple_document("\u{fffc}b");
    doc.attribute_runs = vec![
        attachment_run("A-2", "com.apple.notes.gallery", None),
        AttributeRun::with_length(1),
    ];
    assert!(apply_text_edit(&mut doc, "X\u{fffc}b", &opts(REPLICA_A)).unwrap());
    validate_document_invariants(&doc).unwrap();
    assert_eq!(doc.attribute_runs.len(), 3);
    assert_eq!(doc.attribute_runs[0].len(), 1);
    assert!(doc.attribute_runs[0].attachment_info.is_none());
    assert_eq!(doc.attribute_runs[1].len(), 1);
    assert_eq!(
        doc.attribute_runs[1]
            .attachment_info
            .as_ref()
            .unwrap()
            .attachment_identifier
            .as_deref(),
        Some("A-2")
    );
    assert_eq!(reencode_and_decode(&doc), "X\u{fffc}b");
}

#[test]
fn appending_after_a_trailing_embed_grows_a_fresh_run() {
    let mut doc = simple_document("a\u{fffc}");
    doc.attribute_runs = vec![
        AttributeRun::with_length(1),
        attachment_run("A-3", "com.apple.paper", None),
    ];
    assert!(apply_text_edit(&mut doc, "a\u{fffc} tail", &opts(REPLICA_A)).unwrap());
    validate_document_invariants(&doc).unwrap();
    assert_eq!(doc.attribute_runs[1].len(), 1);
    assert_eq!(
        doc.attribute_runs[1]
            .attachment_info
            .as_ref()
            .unwrap()
            .attachment_identifier
            .as_deref(),
        Some("A-3")
    );
    assert_eq!(doc.attribute_runs[2].len(), 5);
    assert!(doc.attribute_runs[2].attachment_info.is_none());
    assert_eq!(reencode_and_decode(&doc), "a\u{fffc} tail");
}

/// A line broken in two, or two lines joined, is the one line break typed
/// or deleted: no half of the line is deleted and typed again (losing what
/// Markdown doesn't show of it, or refusing the push for an embed in it).
/// Found by `roundtrip_property` (`splices_are_exactly_the_edit`).
#[test]
fn compute_splices_breaks_and_joins_a_line_at_the_line_break() {
    assert_eq!(compute_splices("abcdef", "abc\ndef"), vec![splice(3, 0, "\n")]);
    assert_eq!(compute_splices("abc\ndef\n", "abcdef\n"), vec![splice(3, 1, "")]);
    assert_eq!(
        compute_splices("text \u{fffc}", "text\n\u{fffc}"),
        vec![splice(4, 1, "\n")]
    );
    // A blank line typed above a line of spaces is that line break, not the
    // spaces moved down a line.
    assert_eq!(compute_splices(" \n", "\n \n"), vec![splice(0, 0, "\n")]);

    let mut doc = simple_document("abcdef");
    doc.attribute_runs = vec![
        AttributeRun::with_length(3),
        AttributeRun {
            length: Some(3),
            emphasis: Some(1),
            ..Default::default()
        },
    ];
    assert!(apply_text_edit(&mut doc, "abc\ndef", &opts(REPLICA_A)).unwrap());
    validate_document_invariants(&doc).unwrap();
    let emphasized: Vec<u32> = doc
        .attribute_runs
        .iter()
        .filter(|r| r.emphasis == Some(1))
        .map(|r| r.len())
        .collect();
    assert_eq!(emphasized, vec![3]);
    assert!(!doc.runs.iter().any(|r| r.tombstone));
}

/// Two words changed far apart in a very long line are two splices: the
/// line between them is not deleted and typed again, however long it is.
/// The diff's work is bounded by how much changed, not by the line's length.
#[test]
fn compute_splices_keeps_a_long_line_between_two_edits() {
    let line: String = (0..60_000).map(|i| format!("w{:04} ", i % 9973)).collect();
    assert!(len16(&line) >= 350_000);
    let edited = line.replacen("w0010 ", "W0010 ", 1).replacen("w9000 ", "w9000 new ", 1);
    let started = std::time::Instant::now();
    let splices = compute_splices(&line, &edited);
    let elapsed = started.elapsed();
    assert_eq!(splices, vec![splice(60, 1, "W"), splice(54_005, 0, " new")]);
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    let mut doc = simple_document(&line);
    assert!(apply_text_edit(&mut doc, &edited, &opts(REPLICA_A)).unwrap());
    let deleted: u32 = doc.runs.iter().filter(|r| r.tombstone).map(|r| r.length).sum();
    assert_eq!(deleted, 1);

    // Where far more than that changed, the stretch is one replacement.
    let rewritten: String = line.chars().map(|c| if c == '0' { '1' } else { c }).collect();
    let splices = compute_splices(&line, &rewritten);
    assert_eq!(splices.len(), 1, "{:?}", splices.len());
}
