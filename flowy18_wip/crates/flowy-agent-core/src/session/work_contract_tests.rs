use super::{RequiredDeliverable, WorkContract};

fn pdfs(names: &[&str]) -> WorkContract {
    WorkContract {
        required_items: names
            .iter()
            .map(|&name| RequiredDeliverable {
                filename: (name != "*.pdf").then(|| name.to_owned()),
                extension: "pdf".to_owned(),
            })
            .collect(),
        ..WorkContract::default()
    }
}

#[test]
fn del01_replaying_one_pair_keeps_the_same_gap() {
    let contract = pdfs(&["a.pdf", "b.pdf"]);
    let receipt = ("b.pdf", "a");
    let gap = contract.missing_deliverables(&[receipt]);
    assert_eq!(gap.len(), 1);
    for copies in [2, 3] {
        assert_eq!(contract.missing_deliverables(&vec![receipt; copies]), gap);
    }
}

#[test]
fn del01_crossed_key_and_name_are_order_independent() {
    let contract = pdfs(&["a.pdf", "b.pdf"]);
    let b = ("b.pdf", "a");
    let a = ("a.pdf", "z");
    for pair in [[b, a], [a, b]] {
        assert_eq!(contract.missing_deliverables(&pair), Vec::<String>::new());
        for receipt in pair {
            let mut repeated = pair.to_vec();
            for pos in 0..=pair.len() {
                repeated.insert(pos, receipt);
                assert_eq!(
                    contract.missing_deliverables(&repeated),
                    Vec::<String>::new()
                );
                repeated.remove(pos);
            }
        }
    }
}

#[test]
fn del01_a_filename_can_be_reassigned_to_its_key() {
    let contract = pdfs(&["a.pdf", "b.pdf"]);
    let a = ("a.pdf", "b");
    let z = ("z.pdf", "a");
    for pair in [[a, z], [z, a]] {
        assert_eq!(contract.missing_deliverables(&pair), Vec::<String>::new());
    }
}

#[test]
fn del01_explicit_items_have_priority_over_extension_slots() {
    for names in [["a.pdf", "*.pdf"], ["*.pdf", "a.pdf"]] {
        let contract = pdfs(&names);
        let a = ("a.pdf", "");
        assert_eq!(contract.missing_deliverables(&[a]), ["*.pdf"]);
        assert_eq!(
            contract.missing_deliverables(&[a, ("c.pdf", "")]),
            Vec::<String>::new()
        );
        assert_eq!(
            contract.missing_deliverables(&[("c.txt", "a")]),
            ["a.pdf", "*.pdf"]
        );
    }
}

#[test]
fn del01_short_and_full_keys_require_the_right_extension() {
    let contract = pdfs(&["a.pdf"]);
    for key in ["a", "a.pdf", "A", "A.PDF"] {
        assert_eq!(
            contract.missing_deliverables(&[("renamed.PDF", key)]),
            Vec::<String>::new()
        );
        assert_eq!(contract.missing_deliverables(&[("c.txt", key)]), ["a.pdf"]);
    }
    assert_eq!(
        contract.missing_deliverables(&[("A.PDF", "")]),
        Vec::<String>::new()
    );
    assert_eq!(contract.missing_deliverables(&[("b.pdf", "")]), ["a.pdf"]);
}

#[test]
fn del01_scratch_name_or_key_excludes_the_whole_pair() {
    let contract = pdfs(&["a.pdf", "*.pdf"]);
    let drafts = [("_scratch.pdf", "a"), ("a.pdf", "_scratch")];
    assert_eq!(contract.missing_deliverables(&drafts), ["a.pdf", "*.pdf"]);
}

#[test]
fn del01_only_identical_pairs_collapse() {
    let contract = pdfs(&["*.pdf", "*.pdf"]);
    let one = ("a.pdf", "key");
    assert_eq!(contract.missing_deliverables(&[one, one]), ["*.pdf"]);
    for other in [
        ("a.pdf", "other"),
        ("b.pdf", "key"),
        ("A.PDF", "key"),
        ("a.pdf", "KEY"),
    ] {
        assert_eq!(
            contract.missing_deliverables(&[one, other]),
            Vec::<String>::new()
        );
    }
    assert_eq!(
        WorkContract::default().missing_deliverables(&[one]),
        Vec::<String>::new()
    );
}

// Manually specified edges keep the oracle independent of filename/key parsing.
type Sample = ((&'static str, &'static str), &'static [&'static str]);
const LABELS: [&str; 4] = ["a.pdf", "b.pdf", "c.pdf", "*.pdf"];
const SAMPLES: [Sample; 9] = [
    (("a.pdf", "b"), &["a.pdf", "b.pdf", "*.pdf"]),
    (("b.pdf", "c"), &["b.pdf", "c.pdf", "*.pdf"]),
    (("z.pdf", "a"), &["a.pdf", "*.pdf"]),
    (("a.pdf", "c.pdf"), &["a.pdf", "c.pdf", "*.pdf"]),
    (("c.pdf", "b"), &["c.pdf", "b.pdf", "*.pdf"]),
    (("A.PDF", "b"), &["a.pdf", "b.pdf", "*.pdf"]),
    (("_scratch.pdf", "a"), &[]),
    (("b.pdf", "scratch-note"), &[]),
    (("x.txt", "c.pdf"), &[]),
];

fn best_missing(samples: &[Sample]) -> Vec<&'static str> {
    // For each receipt, either leave it unused or spend it on one open slot.
    let mut outcomes = vec![LABELS.to_vec()];
    for &(_, slots) in samples {
        for i in 0..outcomes.len() {
            for slot in slots {
                if outcomes[i].contains(slot) {
                    let mut rest = outcomes[i].clone();
                    rest.retain(|label| label != slot);
                    outcomes.push(rest);
                }
            }
        }
    }
    outcomes
        .into_iter()
        .min_by_key(|gaps| {
            let explicit = gaps.len() - usize::from(gaps.contains(&"*.pdf"));
            let exact = gaps
                .iter()
                .filter(|label| {
                    samples.iter().any(|((name, _), slots)| {
                        !slots.is_empty() && name.eq_ignore_ascii_case(label)
                    })
                })
                .count();
            (
                explicit,
                gaps.len(),
                exact,
                LABELS.map(|l| gaps.contains(&l)),
            )
        })
        .unwrap()
}

fn check_permutations(contract: &WorkContract, samples: &mut Vec<Sample>) {
    let expected = best_missing(samples);
    let mut pairs: Vec<_> = samples.iter().map(|s| s.0).collect();
    let actual = contract.missing_deliverables(&pairs);
    assert_eq!(actual, expected, "{pairs:?}");
    let valid = samples.iter().filter(|s| !s.1.is_empty()).count();
    assert!(LABELS.len() - actual.len() <= valid);
    for &(pair, _) in samples.iter() {
        for pos in 0..=pairs.len() {
            pairs.insert(pos, pair);
            assert_eq!(
                contract.missing_deliverables(&pairs),
                expected,
                "{pairs:?}"
            );
            pairs.remove(pos);
        }
    }
    if samples.len() < LABELS.len() {
        for sample in SAMPLES {
            if !samples.contains(&sample) {
                samples.push(sample);
                check_permutations(contract, samples);
                samples.pop();
            }
        }
    }
}

#[test]
fn del01_permutations_and_insertions_match_exhaustive_assignments() {
    check_permutations(&pdfs(&LABELS), &mut Vec::new());
}
