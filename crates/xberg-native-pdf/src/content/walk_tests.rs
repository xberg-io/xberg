use super::*;

/// Records the state and depth seen at each operator; `n w` sets the state to `n`.
#[derive(Default)]
struct Trace<const STOP: bool>(Vec<(u8, usize)>);

impl<const STOP: bool> ContentVisitor for Trace<STOP> {
    type State = u8;
    const UNMATCHED_RESTORE: UnmatchedRestore = if STOP {
        UnmatchedRestore::Stop
    } else {
        UnmatchedRestore::Ignore
    };

    fn operator(&mut self, state: &mut u8, depth: usize, operator: Operator) -> bool {
        if let Operator::SetLineWidth { width } = operator {
            *state = width as u8;
        }
        self.0.push((*state, depth));
        !matches!(operator, Operator::EndPath)
    }
}

fn width(width: f32) -> Operator {
    Operator::SetLineWidth { width }
}

#[test]
fn should_restore_the_saved_state_and_keep_it_at_an_unmatched_restore() {
    let mut walk = ContentWalk::new(0);
    let mut trace = Trace::<false>::default();
    for operator in [
        width(1.0),
        Operator::SaveState,
        width(2.0),
        Operator::RestoreState,
        Operator::RestoreState,
    ] {
        assert!(walk.step(&mut trace, operator));
    }
    assert_eq!(trace.0, [(1, 0), (1, 1), (2, 1), (1, 0), (1, 0)]);
    assert!(walk.balanced());
}

#[test]
fn should_stop_before_the_visitor_at_an_unmatched_restore_when_the_visitor_asks() {
    let mut walk = ContentWalk::new(7);
    let mut trace = Trace::<true>::default();
    assert!(!walk.step(&mut trace, Operator::RestoreState));
    assert_eq!(trace.0, []);
    assert!(walk.step(&mut trace, Operator::SaveState));
    assert!(!walk.balanced());
}

#[test]
fn should_stop_when_the_visitor_returns_false() {
    let mut walk = ContentWalk::new(3);
    let mut trace = Trace::<false>::default();
    assert!(!walk.step(&mut trace, Operator::EndPath));
    assert_eq!(trace.0, [(3, 0)]);
}

#[test]
fn should_refuse_an_open_form_before_counting_the_depth() {
    let (first, second) = (ObjectRef::new(1, 0), ObjectRef::new(2, 0));
    let mut forms = OpenForms::default();
    assert!(forms.is_empty());
    assert_eq!(forms.entry(first, 1), FormEntry::Enter);
    forms.push(first);
    assert!(!forms.is_empty());
    assert_eq!(forms.entry(first, 1), FormEntry::Open);
    assert_eq!(forms.entry(second, 1), FormEntry::TooDeep);
    forms.pop();
    assert_eq!(forms.entry(second, 0), FormEntry::TooDeep);
}
