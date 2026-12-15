#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PactlSinkInput {
    pub index: u32,
    pub app_name: String,
    pub binary: Option<String>,
    pub pid: Option<u32>,
}

fn parse_quoted_value(line: &str) -> Option<String> {
    let (_, rhs) = line.split_once('=')?;
    let trimmed = rhs.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

/// Faz parse da saída de `pactl list sink-inputs` em uma lista de streams ativos.
pub fn parse_pactl_sink_inputs(output: &str) -> Vec<PactlSinkInput> {
    let mut results = Vec::new();
    let mut current_index: Option<u32> = None;
    let mut app_name: Option<String> = None;
    let mut binary: Option<String> = None;
    let mut pid: Option<u32> = None;

    let flush = |results: &mut Vec<PactlSinkInput>,
                 current_index: &mut Option<u32>,
                 app_name: &mut Option<String>,
                 binary: &mut Option<String>,
                 pid: &mut Option<u32>| {
        if let Some(index) = current_index.take() {
            let name = app_name
                .take()
                .or_else(|| binary.clone())
                .unwrap_or_else(|| format!("Stream #{index}"));
            results.push(PactlSinkInput {
                index,
                app_name: name,
                binary: binary.take(),
                pid: pid.take().filter(|&p| p > 0),
            });
        } else {
            *app_name = None;
            *binary = None;
            *pid = None;
        }
    };

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("Sink Input #") {
            flush(
                &mut results,
                &mut current_index,
                &mut app_name,
                &mut binary,
                &mut pid,
            );
            current_index = rest.trim().parse::<u32>().ok();
            continue;
        }

        if current_index.is_none() {
            continue;
        }

        if line.starts_with("application.name") {
            app_name = parse_quoted_value(line);
        } else if line.starts_with("application.process.binary") {
            binary = parse_quoted_value(line);
        } else if line.starts_with("application.process.id") {
            pid = parse_quoted_value(line).and_then(|v| v.parse::<u32>().ok());
        }
    }

    flush(
        &mut results,
        &mut current_index,
        &mut app_name,
        &mut binary,
        &mut pid,
    );

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PACTL: &str = r#"
Sink Input #42
	Driver: PipeWire
	Properties:
		application.name = "Firefox"
		application.process.id = "1234"
		application.process.binary = "firefox"

Sink Input #55
	Properties:
		application.name = "Discord"
		application.process.id = "5678"
		application.process.binary = "Discord"
"#;

    #[test]
    fn parses_sink_inputs_from_pactl() {
        let items = parse_pactl_sink_inputs(SAMPLE_PACTL);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0],
            PactlSinkInput {
                index: 42,
                app_name: "Firefox".into(),
                binary: Some("firefox".into()),
                pid: Some(1234),
            }
        );
        assert_eq!(items[1].index, 55);
        assert_eq!(items[1].pid, Some(5678));
    }
}
