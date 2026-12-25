//! The question about trusting a folder takes no answer from what was being typed when it appeared.

use super::*;
use crate::modal::{Modal, Trust};

/// The answer after each of `keys`, pressed that many milliseconds after the question could be read.
fn answers(keys: &[(u64, KeyCode)]) -> Vec<Option<bool>> {
    let (mut a, _rx) = app();
    let t0 = Instant::now();
    fx_at(&mut a, t0, 0);
    a.modal = Some(Modal::Trust(Trust::new("/p".into(), "x".into(), None)));
    a.permission_at = Some(a.now());
    let mut press_at = |&(ms, code): &(u64, KeyCode)| {
        fx_at(&mut a, t0, ms);
        press(&mut a, code);
        a.trust_answer
    };
    keys.iter().map(&mut press_at).collect()
}

#[test]
fn a_key_on_its_way_when_the_question_appears_answers_nothing() {
    use KeyCode::{Char, Enter, Esc};
    for key in [Enter, Esc, Char('y'), Char('1'), Char('n')] {
        assert_eq!(answers(&[(0, key), (390, key), (700, key)]), [None; 3], "{key:?}");
    }
    assert_eq!(answers(&[(450, Char('y'))]), [Some(true)]);
    assert_eq!(answers(&[(450, Enter)]), [Some(true)]);
    assert_eq!(answers(&[(450, Esc)]), [Some(false)]);
}

#[test]
fn the_letters_of_a_word_and_the_enter_after_it_answer_nothing() {
    use KeyCode::{Char, Enter};
    let word = [(2000, Char('t')), (2150, Char('y')), (2300, Char('p')), (2450, Char('o')), (2600, Enter)];
    assert_eq!(answers(&word), [None; 5]);
    let then = [(2000, Char('t')), (2150, Char('y')), (3200, Char('y'))];
    assert_eq!(answers(&then), [None, None, Some(true)], "after a pause it is an answer");
}

/// An answer of the terminal that came after nobody waits for it any more: Alt+], then its characters.
#[test]
fn the_bytes_of_an_answer_read_as_keys_trust_nothing() {
    let (mut a, _rx) = app();
    a.modal = Some(Modal::Trust(Trust::new("/p".into(), "x".into(), None)));
    crate::event::key(&mut a, KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT));
    "11;rgb:1111/1111/1111".chars().for_each(|c| press(&mut a, KeyCode::Char(c)));
    assert!(a.trust_answer.is_none() && a.modal.is_some());
}
