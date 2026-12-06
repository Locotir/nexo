use super::rewound_text;

#[test]
fn a_rewind_to_nothing_does_not_say_zero_kept() {
    assert_eq!(rewound_text(2, 0, ""), "rewound: 2 messages dropped");
    assert_eq!(rewound_text(3, 1, ""), "rewound: 3 messages dropped, 1 kept");
}
