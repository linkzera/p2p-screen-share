use std::collections::{HashMap, HashSet};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeWireNode {
    pub id: u32,
    pub node_name: Option<String>,
    pub media_class: Option<String>,
    pub app_name: Option<String>,
    pub binary: Option<String>,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeWirePort {
    pub id: u32,
    pub node_id: u32,
    pub direction: String,
    pub name: Option<String>,
    pub channel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeWireLink {
    pub id: u32,
    pub output_node_id: u32,
    pub output_port_id: u32,
    pub input_node_id: u32,
    pub input_port_id: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PipeWireGraph {
    pub nodes: Vec<PipeWireNode>,
    pub ports: Vec<PipeWirePort>,
    pub links: Vec<PipeWireLink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PortLinkPair {
    pub output_port_id: u32,
    pub input_port_id: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DesiredLinkPlan {
    pub capture_node_found: bool,
    pub to_create: Vec<PortLinkPair>,
    pub to_remove: Vec<u32>,
}

fn as_non_empty_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn as_u32(value: Option<&Value>) -> Option<u32> {
    match value? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Faz parse da saída JSON de `pw-dump` em nós, portas e links normalizados.
/// Retorna grafo vazio se o JSON for malformado ou não for um array.
pub fn parse_pipewire_graph(json_text: &str) -> PipeWireGraph {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json_text) else {
        return PipeWireGraph::default();
    };

    let mut graph = PipeWireGraph::default();

    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = as_u32(obj.get("id")) else {
            continue;
        };
        let Some(obj_type) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(info) = obj.get("info").and_then(Value::as_object) else {
            continue;
        };
        let props = info.get("props").and_then(Value::as_object);

        match obj_type {
            "PipeWire:Interface:Node" => {
                graph.nodes.push(PipeWireNode {
                    id,
                    node_name: as_non_empty_string(props.and_then(|p| p.get("node.name"))),
                    media_class: as_non_empty_string(props.and_then(|p| p.get("media.class"))),
                    app_name: as_non_empty_string(props.and_then(|p| p.get("application.name"))),
                    binary: as_non_empty_string(
                        props.and_then(|p| p.get("application.process.binary")),
                    ),
                    pid: as_u32(props.and_then(|p| p.get("application.process.id")))
                        .filter(|&pid| pid > 0),
                });
            }
            "PipeWire:Interface:Port" => {
                let node_id = as_u32(props.and_then(|p| p.get("node.id")));
                let direction = as_non_empty_string(info.get("direction"));
                if let (Some(node_id), Some(direction)) = (node_id, direction) {
                    graph.ports.push(PipeWirePort {
                        id,
                        node_id,
                        direction,
                        name: as_non_empty_string(props.and_then(|p| p.get("port.name"))),
                        channel: as_non_empty_string(props.and_then(|p| p.get("audio.channel")))
                            .map(|c| c.to_ascii_uppercase()),
                    });
                }
            }
            "PipeWire:Interface:Link" => {
                let output_node_id = as_u32(info.get("output-node-id"));
                let output_port_id = as_u32(info.get("output-port-id"));
                let input_node_id = as_u32(info.get("input-node-id"));
                let input_port_id = as_u32(info.get("input-port-id"));
                if let (
                    Some(output_node_id),
                    Some(output_port_id),
                    Some(input_node_id),
                    Some(input_port_id),
                ) = (output_node_id, output_port_id, input_node_id, input_port_id)
                {
                    graph.links.push(PipeWireLink {
                        id,
                        output_node_id,
                        output_port_id,
                        input_node_id,
                        input_port_id,
                    });
                }
            }
            _ => {}
        }
    }

    graph
}

fn find_stereo_ports<'a>(
    ports: &[&'a PipeWirePort],
) -> (Option<&'a PipeWirePort>, Option<&'a PipeWirePort>) {
    let left = ports
        .iter()
        .copied()
        .find(|p| p.channel.as_deref() == Some("FL"))
        .or_else(|| {
            ports.iter().copied().find(|p| {
                p.name
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_uppercase().ends_with("_FL"))
            })
        })
        .or_else(|| ports.first().copied());

    let right = ports
        .iter()
        .copied()
        .find(|p| p.channel.as_deref() == Some("FR"))
        .or_else(|| {
            ports.iter().copied().find(|p| {
                p.name
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_uppercase().ends_with("_FR"))
            })
        })
        .or_else(|| {
            ports
                .iter()
                .copied()
                .find(|p| Some(p.id) != left.map(|l| l.id))
        })
        .or(left);

    (left, right)
}

/// Calcula quais links PipeWire devem ser criados ou removidos para que `capture_node_name`
/// receba áudio de todos os nós `Stream/Output/Audio` aceitos por `include_node`.
pub fn compute_desired_links<F>(
    graph: &PipeWireGraph,
    capture_node_name: &str,
    include_node: F,
) -> DesiredLinkPlan
where
    F: Fn(&PipeWireNode) -> bool,
{
    let mut ports_by_node: HashMap<u32, Vec<&PipeWirePort>> = HashMap::new();
    for port in &graph.ports {
        ports_by_node.entry(port.node_id).or_default().push(port);
    }

    let Some(capture_node) = graph
        .nodes
        .iter()
        .find(|n| n.node_name.as_deref() == Some(capture_node_name))
    else {
        return DesiredLinkPlan::default();
    };

    let capture_input_ports: Vec<&PipeWirePort> = ports_by_node
        .get(&capture_node.id)
        .map(|ports| {
            ports
                .iter()
                .copied()
                .filter(|p| p.direction == "input")
                .collect()
        })
        .unwrap_or_default();

    let (Some(in_left), Some(in_right)) = find_stereo_ports(&capture_input_ports) else {
        return DesiredLinkPlan::default();
    };

    let mut desired_pairs = Vec::new();
    let mut desired_set = HashSet::new();
    let mut add_pair = |output_port_id: u32, input_port_id: u32| {
        let pair = PortLinkPair {
            output_port_id,
            input_port_id,
        };
        if desired_set.insert(pair) {
            desired_pairs.push(pair);
        }
    };

    for node in &graph.nodes {
        if node.media_class.as_deref() != Some("Stream/Output/Audio") {
            continue;
        }
        if node.id == capture_node.id || node.node_name.as_deref() == Some(capture_node_name) {
            continue;
        }
        if !include_node(node) {
            continue;
        }

        let output_ports: Vec<&PipeWirePort> = ports_by_node
            .get(&node.id)
            .map(|ports| {
                ports
                    .iter()
                    .copied()
                    .filter(|p| p.direction == "output")
                    .collect()
            })
            .unwrap_or_default();

        if output_ports.is_empty() {
            continue;
        }

        if output_ports.len() == 1
            || output_ports
                .iter()
                .any(|p| p.channel.as_deref() == Some("MONO"))
        {
            let mono = output_ports
                .iter()
                .copied()
                .find(|p| p.channel.as_deref() == Some("MONO"))
                .unwrap_or(output_ports[0]);
            add_pair(mono.id, in_left.id);
            add_pair(mono.id, in_right.id);
            continue;
        }

        let (out_left, out_right) = find_stereo_ports(&output_ports);
        if let Some(out_left) = out_left {
            add_pair(out_left.id, in_left.id);
        }
        if let Some(out_right) = out_right {
            add_pair(out_right.id, in_right.id);
        }
    }

    let existing_to_capture: Vec<&PipeWireLink> = graph
        .links
        .iter()
        .filter(|l| l.input_node_id == capture_node.id)
        .collect();
    let existing_set: HashSet<PortLinkPair> = existing_to_capture
        .iter()
        .map(|l| PortLinkPair {
            output_port_id: l.output_port_id,
            input_port_id: l.input_port_id,
        })
        .collect();

    let to_create = desired_pairs
        .into_iter()
        .filter(|pair| !existing_set.contains(pair))
        .collect();
    let to_remove = existing_to_capture
        .into_iter()
        .filter(|l| {
            !desired_set.contains(&PortLinkPair {
                output_port_id: l.output_port_id,
                input_port_id: l.input_port_id,
            })
        })
        .map(|l| l.id)
        .collect();

    DesiredLinkPlan {
        capture_node_found: true,
        to_create,
        to_remove,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_DUMP: &str = r#"[
      {
        "id": 10,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "node.name": "salinha-cap-1",
            "media.class": "Stream/Input/Audio"
          }
        }
      },
      {
        "id": 11,
        "type": "PipeWire:Interface:Port",
        "info": {
          "direction": "input",
          "props": { "node.id": 10, "port.name": "input_FL", "audio.channel": "FL" }
        }
      },
      {
        "id": 12,
        "type": "PipeWire:Interface:Port",
        "info": {
          "direction": "input",
          "props": { "node.id": 10, "port.name": "input_FR", "audio.channel": "FR" }
        }
      },
      {
        "id": 20,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "node.name": "firefox",
            "media.class": "Stream/Output/Audio",
            "application.name": "Firefox",
            "application.process.binary": "firefox",
            "application.process.id": 4242
          }
        }
      },
      {
        "id": 21,
        "type": "PipeWire:Interface:Port",
        "info": {
          "direction": "output",
          "props": { "node.id": 20, "port.name": "output_FL", "audio.channel": "FL" }
        }
      },
      {
        "id": 22,
        "type": "PipeWire:Interface:Port",
        "info": {
          "direction": "output",
          "props": { "node.id": 20, "port.name": "output_FR", "audio.channel": "FR" }
        }
      },
      {
        "id": 30,
        "type": "PipeWire:Interface:Node",
        "info": {
          "props": {
            "node.name": "discord",
            "media.class": "Stream/Output/Audio",
            "application.name": "Discord",
            "application.process.binary": "Discord",
            "application.process.id": 5555
          }
        }
      },
      {
        "id": 31,
        "type": "PipeWire:Interface:Port",
        "info": {
          "direction": "output",
          "props": { "node.id": 30, "port.name": "output_MONO", "audio.channel": "MONO" }
        }
      },
      {
        "id": 99,
        "type": "PipeWire:Interface:Link",
        "info": {
          "output-node-id": 30,
          "output-port-id": 31,
          "input-node-id": 10,
          "input-port-id": 11
        }
      }
    ]"#;

    #[test]
    fn parses_pipewire_dump_and_plans_links_excluding_apps() {
        let graph = parse_pipewire_graph(SAMPLE_DUMP);
        assert_eq!(graph.nodes.len(), 3);
        assert_eq!(graph.ports.len(), 5);
        assert_eq!(graph.links.len(), 1);

        let plan = compute_desired_links(&graph, "salinha-cap-1", |node| {
            node.app_name.as_deref() != Some("Discord")
        });
        assert!(plan.capture_node_found);
        assert_eq!(
            plan.to_create,
            vec![
                PortLinkPair {
                    output_port_id: 21,
                    input_port_id: 11,
                },
                PortLinkPair {
                    output_port_id: 22,
                    input_port_id: 12,
                },
            ]
        );
        assert_eq!(plan.to_remove, vec![99]);
    }

    #[test]
    fn returns_empty_graph_on_malformed_json() {
        let graph = parse_pipewire_graph("{not-an-array");
        assert!(graph.nodes.is_empty());
        assert!(graph.ports.is_empty());
        assert!(graph.links.is_empty());
    }
}
