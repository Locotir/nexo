use super::*;

#[test]
fn paging_takes_tool_output_before_the_persons_instructions() {
    let person = json!({"role":"user", "content":"keep this instruction ".repeat(800)});
    let result = json!({"role":"user", "content":[{"type":"tool_result", "tool_use_id":"c1", "content":"log row\n".repeat(1500)}]});
    let mut view = vec![json!({"role":"user", "content":"start"}), person.clone(), result];
    assert_eq!(page(&mut view, 1500), vec![2]);
    assert_eq!(view[1], person);
    assert!(view[2].to_string().contains("left out here"));
}

#[test]
fn paging_preserves_user_text_with_image_or_document() {
    for kind in ["image", "document"] {
        let message = json!({"role":"user", "content":[
            {"type":"text", "text":"caption ".repeat(4000)},
            {"type":kind, "source":{"type":"url", "url":"https://example.invalid/a"}}
        ]});
        let mut view = vec![message.clone(), json!({"role":"user", "content":"plain ".repeat(5000)})];
        assert_eq!(page(&mut view, 4000), vec![1]);
        assert_eq!(view[0], message);
        assert!(view[1].to_string().contains("left out here"));
    }
}

#[test]
fn paging_preserves_nested_multimodal_results_but_pages_plain_text() {
    let text = "caption ".repeat(4000);
    let result = json!({"type":"tool_result", "content":[
        {"type":"text", "text":text},
        {"type":"tool_result", "content":[{"type":"image", "source":{"type":"url", "url":"https://example.invalid/a"}}]}
    ]});
    let mut view = vec![
        json!({"role":"user", "content":[result.clone()]}),
        json!({"role":"user", "content":[{"type":"text", "text":"plain ".repeat(5000)}]}),
    ];
    let changed = page(&mut view, 4000);
    assert_eq!(view[0]["content"][0], result);
    assert_eq!(changed, vec![1]);
    assert!(view[1].to_string().contains("left out here"));
}
