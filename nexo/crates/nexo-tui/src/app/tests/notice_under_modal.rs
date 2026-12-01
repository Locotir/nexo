//! An "Update ready" card is not drawn beside an open window (its edge would be sliced) and is back when it closes.

use super::*;
use crate::modal::Modal;

fn shown(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    crate::draw_frame(&mut t, a).unwrap();
    crate::ui::rows_of(t.backend().buffer())
}

fn card_cells(rows: &[String]) -> usize {
    rows.iter()
        .filter(|r| r.contains("Update ready") || r.contains("ready-built") || r.contains("restart nexo"))
        .count()
}

#[test]
fn a_window_hides_the_update_card_and_closing_it_brings_the_card_back() {
    for (w, h) in [(100, 30), (200, 50)] {
        let (mut a, _rx) = app();
        a.opts.animations = false;
        a.push(Block::Update { behind: 3 });
        let before = shown(&mut a, w, h);
        assert!(card_cells(&before) >= 3, "{w}x{h}: the card is in sight\n{}", before.join("\n"));
        a.modal = Some(Modal::Help { scroll: 0, query: String::new() });
        let open = shown(&mut a, w, h);
        assert_eq!(card_cells(&open), 0, "{w}x{h}: no piece of the card beside the window\n{}", open.join("\n"));
        assert!(open.iter().all(|r| !r.contains('⬆')), "{w}x{h}\n{}", open.join("\n"));
        a.modal = None;
        let after = shown(&mut a, w, h);
        assert!(card_cells(&after) >= 3, "{w}x{h}: the card is back\n{}", after.join("\n"));
    }
}
