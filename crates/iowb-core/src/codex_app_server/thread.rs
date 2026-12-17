fn parse_thread_id(result: &Value) -> Result<String> {
    let thread = result.get("thread").ok_or_else(|| {
        CoreError::InvalidInput("Codex thread/read response omitted thread".to_string())
    })?;
    thread
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            CoreError::InvalidInput("Codex thread/read response omitted thread id".to_string())
        })
}

fn parse_thread_snapshot(
    id: String,
    turns: &[Value],
    item_entries: &[Value],
) -> Result<CodexThreadSnapshot> {
    let mut items_by_turn = HashMap::<String, Vec<Value>>::new();
    let mut seen_item_ids = HashSet::new();
    for entry in item_entries {
        let Some(turn_id) = entry.get("turnId").and_then(Value::as_str) else {
            continue;
        };
        let Some(item) = entry.get("item") else {
            continue;
        };
        let Some(item_id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if seen_item_ids.insert(item_id.to_string()) {
            items_by_turn
                .entry(turn_id.to_string())
                .or_default()
                .push(item.clone());
        }
    }
    let turns = turns
        .iter()
        .filter_map(|turn| {
            let turn_id = turn.get("id").and_then(Value::as_str)?;
            let items = items_by_turn
                .get(turn_id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            parse_thread_turn(turn, items)
        })
        .collect();
    Ok(CodexThreadSnapshot { id, turns })
}

fn parse_thread_snapshot_with_embedded_items(
    id: String,
    turns: &[Value],
) -> Result<CodexThreadSnapshot> {
    let mut item_entries = Vec::new();
    for turn in turns {
        let Some(turn_id) = turn.get("id").and_then(Value::as_str) else {
            continue;
        };
        for item in turn
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            item_entries.push(json!({"turnId": turn_id, "item": item}));
        }
    }
    parse_thread_snapshot(id, turns, &item_entries)
}

fn parse_thread_turn(value: &Value, items: &[Value]) -> Option<CodexThreadTurn> {
    let id = value.get("id")?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed")
        .to_string();
    let mut user_item_ids = Vec::new();
    let mut user_texts = Vec::new();
    for item in items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("userMessage"))
    {
        if let Some(item_id) = item.get("id").and_then(Value::as_str) {
            user_item_ids.push(item_id.to_string());
        }
        let text = item
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|content| content.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|content| content.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        if !text.trim().is_empty() {
            user_texts.push(text);
        }
    }
    Some(CodexThreadTurn {
        id: id.to_string(),
        status,
        user_item_ids,
        user_text: user_texts.join("\n"),
    })
}
