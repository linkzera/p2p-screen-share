export interface PipeWireNode {
  id: number;
  nodeName: string | null;
  mediaClass: string | null;
  appName: string | null;
  binary: string | null;
  pid: string | null;
}

export interface PipeWirePort {
  id: number;
  nodeId: number;
  direction: 'input' | 'output' | string;
  name: string | null;
  channel: string | null;
}

export interface PipeWireLink {
  id: number;
  outputNodeId: number;
  outputPortId: number;
  inputNodeId: number;
  inputPortId: number;
}

export interface PipeWireGraph {
  nodes: PipeWireNode[];
  ports: PipeWirePort[];
  links: PipeWireLink[];
}

export interface PortLinkPair {
  outputPortId: number;
  inputPortId: number;
}

export interface DesiredLinkPlan {
  captureNodeFound: boolean;
  toCreate: PortLinkPair[];
  toRemove: number[];
}

function asNonEmptyString(value: unknown): string | null {
  if (typeof value === 'string') {
    const trimmed = value.trim();
    return trimmed.length > 0 ? trimmed : null;
  }
  if (typeof value === 'number' && Number.isFinite(value)) {
    return String(value);
  }
  return null;
}

function asPositiveInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value >= 0 ? value : null;
}

/**
 * Parses `pw-dump` JSON output into normalized nodes, ports, and links.
 * Returns an empty graph if JSON is malformed or not an array.
 */
export function parsePipeWireGraph(jsonText: string): PipeWireGraph {
  let parsed: unknown;
  try {
    parsed = JSON.parse(jsonText);
  } catch {
    return { nodes: [], ports: [], links: [] };
  }

  if (!Array.isArray(parsed)) {
    return { nodes: [], ports: [], links: [] };
  }

  const nodes: PipeWireNode[] = [];
  const ports: PipeWirePort[] = [];
  const links: PipeWireLink[] = [];

  for (const item of parsed) {
    if (!item || typeof item !== 'object') continue;
    const obj = item as Record<string, unknown>;
    const id = asPositiveInt(obj.id);
    const type = typeof obj.type === 'string' ? obj.type : null;
    const info =
      obj.info && typeof obj.info === 'object' ? (obj.info as Record<string, unknown>) : null;
    if (id === null || !type || !info) continue;

    const props =
      info.props && typeof info.props === 'object' ? (info.props as Record<string, unknown>) : {};

    if (type === 'PipeWire:Interface:Node') {
      nodes.push({
        id,
        nodeName: asNonEmptyString(props['node.name']),
        mediaClass: asNonEmptyString(props['media.class']),
        appName: asNonEmptyString(props['application.name']),
        binary: asNonEmptyString(props['application.process.binary']),
        pid: asNonEmptyString(props['application.process.id']),
      });
    } else if (type === 'PipeWire:Interface:Port') {
      const nodeId = asPositiveInt(props['node.id']);
      const direction = asNonEmptyString(info.direction);
      if (nodeId !== null && direction) {
        ports.push({
          id,
          nodeId,
          direction,
          name: asNonEmptyString(props['port.name']),
          channel: asNonEmptyString(props['audio.channel'])?.toUpperCase() ?? null,
        });
      }
    } else if (type === 'PipeWire:Interface:Link') {
      const outputNodeId = asPositiveInt(info['output-node-id']);
      const outputPortId = asPositiveInt(info['output-port-id']);
      const inputNodeId = asPositiveInt(info['input-node-id']);
      const inputPortId = asPositiveInt(info['input-port-id']);
      if (
        outputNodeId !== null &&
        outputPortId !== null &&
        inputNodeId !== null &&
        inputPortId !== null
      ) {
        links.push({
          id,
          outputNodeId,
          outputPortId,
          inputNodeId,
          inputPortId,
        });
      }
    }
  }

  return { nodes, ports, links };
}

function findStereoPorts(ports: PipeWirePort[]): {
  left: PipeWirePort | undefined;
  right: PipeWirePort | undefined;
} {
  const left =
    ports.find((p) => p.channel === 'FL') ??
    ports.find((p) => p.name?.toUpperCase().endsWith('_FL')) ??
    ports[0];

  const right =
    ports.find((p) => p.channel === 'FR') ??
    ports.find((p) => p.name?.toUpperCase().endsWith('_FR')) ??
    ports.find((p) => p.id !== left?.id) ??
    left;

  return { left, right };
}

/**
 * Computes which PipeWire links should be created or removed so that `captureNodeName`
 * receives audio from all `Stream/Output/Audio` nodes except those matched by `isExcludedNode`.
 */
export function computeDesiredSystemLinks(
  graph: PipeWireGraph,
  captureNodeName: string,
  isExcludedNode: (node: PipeWireNode) => boolean,
): DesiredLinkPlan {
  // Index ports by node once instead of filtering the whole list per stream.
  const portsByNode = new Map<number, PipeWirePort[]>();
  for (const port of graph.ports) {
    const arr = portsByNode.get(port.nodeId);
    if (arr) arr.push(port);
    else portsByNode.set(port.nodeId, [port]);
  }
  const pairKey = (outputPortId: number, inputPortId: number): string | number =>
    outputPortId < 2 ** 21 && inputPortId < 2 ** 21
      ? outputPortId * 2 ** 32 + inputPortId
      : `${outputPortId}:${inputPortId}`;

  const captureNode = graph.nodes.find((n) => n.nodeName === captureNodeName);
  if (!captureNode) {
    return { captureNodeFound: false, toCreate: [], toRemove: [] };
  }

  const captureInputPorts = (portsByNode.get(captureNode.id) ?? []).filter(
    (p) => p.direction === 'input',
  );
  if (captureInputPorts.length === 0) {
    return { captureNodeFound: false, toCreate: [], toRemove: [] };
  }

  const { left: inLeft, right: inRight } = findStereoPorts(captureInputPorts);
  if (!inLeft || !inRight) {
    return { captureNodeFound: false, toCreate: [], toRemove: [] };
  }

  const desiredPairs: PortLinkPair[] = [];
  const desiredKeySet = new Set<string | number>();

  const addDesiredPair = (outputPortId: number, inputPortId: number) => {
    const key = pairKey(outputPortId, inputPortId);
    if (!desiredKeySet.has(key)) {
      desiredKeySet.add(key);
      desiredPairs.push({ outputPortId, inputPortId });
    }
  };

  for (const node of graph.nodes) {
    if (node.mediaClass !== 'Stream/Output/Audio') continue;
    if (node.id === captureNode.id || node.nodeName === captureNodeName) continue;
    if (isExcludedNode(node)) continue;

    const outputPorts = (portsByNode.get(node.id) ?? []).filter((p) => p.direction === 'output');
    if (outputPorts.length === 0) continue;

    if (outputPorts.length === 1 || outputPorts.some((p) => p.channel === 'MONO')) {
      const monoPort = outputPorts.find((p) => p.channel === 'MONO') ?? outputPorts[0]!;
      addDesiredPair(monoPort.id, inLeft.id);
      addDesiredPair(monoPort.id, inRight.id);
      continue;
    }

    const { left: outLeft, right: outRight } = findStereoPorts(outputPorts);
    if (outLeft) {
      addDesiredPair(outLeft.id, inLeft.id);
    }
    if (outRight) {
      addDesiredPair(outRight.id, inRight.id);
    }
  }

  const existingToCapture = graph.links.filter((l) => l.inputNodeId === captureNode.id);
  const existingKeySet = new Set(
    existingToCapture.map((l) => pairKey(l.outputPortId, l.inputPortId)),
  );

  const toCreate = desiredPairs.filter(
    (pair) => !existingKeySet.has(pairKey(pair.outputPortId, pair.inputPortId)),
  );
  const toRemove = existingToCapture
    .filter((l) => !desiredKeySet.has(pairKey(l.outputPortId, l.inputPortId)))
    .map((l) => l.id);

  return {
    captureNodeFound: true,
    toCreate,
    toRemove,
  };
}
