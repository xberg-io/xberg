use super::*;
use crate::content::GraphicsStateStack;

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

/// Keeps `whole` in a capped graphics-state stack and `level` in the walk.
struct Capped {
    graphics: GraphicsStateStack,
    level: u32,
}

impl WalkState for Capped {
    type Saved = u32;

    fn save(&mut self) -> u32 {
        self.graphics.save();
        self.level
    }

    fn restore(&mut self, level: u32) {
        self.graphics.restore();
        self.level = level;
    }
}

struct Nothing;

impl ContentVisitor for Nothing {
    type State = Capped;
    const UNMATCHED_RESTORE: UnmatchedRestore = UnmatchedRestore::Ignore;

    fn operator(&mut self, _state: &mut Capped, _depth: usize, _operator: Operator) -> bool {
        true
    }
}

#[test]
fn should_save_past_the_graphics_state_cap_as_the_stack_does_and_keep_every_level_of_the_rest() {
    let mut walk = ContentWalk::new(Capped {
        graphics: GraphicsStateStack::new(),
        level: 0,
    });
    // The stack keeps its initial state and 255 saved ones.
    for level in 1..=255 {
        walk.state.level = level;
        walk.state.graphics.current_mut().line_width = level as f32;
        walk.step(&mut Nothing, Operator::SaveState);
    }
    walk.state.graphics.current_mut().line_width = 500.0;
    for level in [600, 601] {
        walk.state.level = level;
        walk.step(&mut Nothing, Operator::SaveState);
    }
    walk.state.level = 700;
    walk.state.graphics.current_mut().line_width = 700.0;

    let mut seen = Vec::new();
    for _ in 0..3 {
        walk.step(&mut Nothing, Operator::RestoreState);
        seen.push((walk.state.level, walk.state.graphics.current().line_width));
    }
    assert_eq!(seen, [(601, 700.0), (600, 500.0), (255, 255.0)]);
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

/// Counts the restores that reach a state keeping its own stack.
#[derive(Default)]
struct OwnStack {
    matched: u32,
    unmatched: u32,
}

impl WalkState for OwnStack {
    type Saved = ();

    fn save(&mut self) {}

    fn restore(&mut self, (): ()) {
        self.matched += 1;
    }

    fn restore_unmatched(&mut self) {
        self.unmatched += 1;
    }
}

struct Ignoring;

impl ContentVisitor for Ignoring {
    type State = OwnStack;
    const UNMATCHED_RESTORE: UnmatchedRestore = UnmatchedRestore::Ignore;

    fn operator(&mut self, _state: &mut OwnStack, _depth: usize, _operator: Operator) -> bool {
        true
    }
}

#[test]
fn should_tell_the_state_of_a_restore_that_no_save_of_the_walk_matches() {
    let mut walk = ContentWalk::new(OwnStack::default());
    for operator in [
        Operator::RestoreState,
        Operator::SaveState,
        Operator::RestoreState,
        Operator::RestoreState,
    ] {
        assert!(walk.step(&mut Ignoring, operator));
    }
    assert_eq!((walk.state.matched, walk.state.unmatched), (1, 2));
}
