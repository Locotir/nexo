use super::*;
use nexo_core::tool::{TodoItem, TodoStatus};

fn item(text: &str, status: TodoStatus) -> TodoItem {
    TodoItem { text: text.into(), status }
}

#[test]
fn the_todo_block_lists_each_item_with_its_mark_inside_the_tag() {
    let b = todo_block(&[
        item("pending item", TodoStatus::Pending),
        item("working item", TodoStatus::InProgress),
        item("finished item", TodoStatus::Done),
    ]);
    // the facts only: the items, their marks and the count, with no instruction around them
    assert_eq!(b, "<todo-list>\n[ ] pending item\n[>] working item\n[x] finished item\n1/3 done\n</todo-list>");
}

#[test]
fn a_tool_without_items_adds_no_todo_section() {
    let set = ToolSet::new().with(Arc::new(nexo_tools::todo::Todo::new()));
    assert!(set.get("todo").and_then(|t| t.todo_items()).is_none());
}
