use termian_native::editor_file::LIMIT;

fn indent(out: &mut String, depth: usize) -> Result<(), String> {
    if depth > 256 || out.len() + 2 * depth + 1 > LIMIT {
        return Err("Formatted file exceeds the editor limit.".into());
    }
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
    Ok(())
}

pub fn json(source: &str) -> Result<String, String> {
    serde_json::from_str::<serde_json::Value>(source).map_err(|e| e.to_string())?;
    let mut out = String::new();
    let mut depth = 0;
    let (mut string, mut escaped, mut opening) = (false, false, false);
    for c in source.chars() {
        if string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                string = false;
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        if opening && !matches!(c, ']' | '}') {
            indent(&mut out, depth)?;
        }
        match c {
            '{' | '[' => {
                depth += 1;
                out.push(c);
            }
            '}' | ']' => {
                depth -= 1;
                if !opening {
                    indent(&mut out, depth)?;
                }
                out.push(c);
            }
            ',' => {
                out.push(c);
                indent(&mut out, depth)?;
            }
            ':' => out.push_str(": "),
            '"' => {
                string = true;
                out.push(c);
            }
            _ => out.push(c),
        }
        opening = matches!(c, '[' | '{');
    }
    Ok(out)
}

pub fn xml(source: &str) -> Result<String, String> {
    let doc = roxmltree::Document::parse(source).map_err(|e| e.to_string())?;
    let mut edits = Vec::new();
    for element in doc.descendants().filter(|n| n.is_element()) {
        if element
            .ancestors()
            .find_map(|n| n.attribute(("http://www.w3.org/XML/1998/namespace", "space")))
            == Some("preserve")
        {
            continue;
        }
        let mut children = element.children();
        if children.clone().any(|n| {
            n.is_text()
                && !source[n.range()]
                    .bytes()
                    .all(|c| matches!(c, b' ' | b'\r' | b'\n' | b'\t'))
        }) {
            continue;
        }
        let Some(first) = children.next() else {
            continue;
        };
        let depth = element.ancestors().count() - 1;
        let mut start = first.range().start;
        let mut any = false;
        for child in element.children().filter(|n| !n.is_text()) {
            edits.push((start..child.range().start, depth));
            start = child.range().end;
            any = true;
        }
        if any {
            edits.push((start..element.last_child().unwrap().range().end, depth - 1));
        }
    }
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::new();
    let mut pos = 0;
    for (r, depth) in edits {
        if !source[r.clone()]
            .bytes()
            .all(|c| matches!(c, b' ' | b'\r' | b'\n' | b'\t'))
        {
            return Err("Cannot reindent XML without changing its content.".into());
        }
        out.push_str(&source[pos..r.start]);
        indent(&mut out, depth)?;
        pos = r.end;
    }
    out.push_str(&source[pos..]);
    Ok(out)
}
