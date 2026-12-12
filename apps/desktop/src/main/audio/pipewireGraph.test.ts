import { describe, expect, it } from 'vitest';
import { isEchoExcludedApp } from './excludedApps';
import { computeDesiredSystemLinks, parsePipeWireGraph } from './pipewireGraph';

describe('parsePipeWireGraph', () => {
  it('parses nodes, ports, and links from pw-dump JSON and ignores invalid input', () => {
    expect(parsePipeWireGraph('not-json')).toEqual({ nodes: [], ports: [], links: [] });
    expect(parsePipeWireGraph('{}')).toEqual({ nodes: [], ports: [], links: [] });

    const raw = JSON.stringify([
      {
        id: 121,
        type: 'PipeWire:Interface:Node',
        info: {
          props: {
            'node.name': 'vesktop',
            'media.class': 'Stream/Output/Audio',
            'application.name': 'vesktop',
            'application.process.binary': 'vesktop',
            'application.process.id': 56755,
          },
        },
      },
      {
        id: 122,
        type: 'PipeWire:Interface:Port',
        info: {
          direction: 'output',
          props: {
            'node.id': 121,
            'port.name': 'output_FL',
            'audio.channel': 'FL',
          },
        },
      },
      {
        id: 126,
        type: 'PipeWire:Interface:Link',
        info: {
          'output-node-id': 121,
          'output-port-id': 122,
          'input-node-id': 200,
          'input-port-id': 201,
        },
      },
    ]);

    expect(parsePipeWireGraph(raw)).toEqual({
      nodes: [
        {
          id: 121,
          nodeName: 'vesktop',
          mediaClass: 'Stream/Output/Audio',
          appName: 'vesktop',
          binary: 'vesktop',
          pid: '56755',
        },
      ],
      ports: [
        {
          id: 122,
          nodeId: 121,
          direction: 'output',
          name: 'output_FL',
          channel: 'FL',
        },
      ],
      links: [
        {
          id: 126,
          outputNodeId: 121,
          outputPortId: 122,
          inputNodeId: 200,
          inputPortId: 201,
        },
      ],
    });
  });
});

describe('computeDesiredSystemLinks', () => {
  const baseGraph = {
    nodes: [
      {
        id: 900,
        nodeName: 'salinha-p2p-sys-1000-1',
        mediaClass: 'Stream/Input/Audio',
        appName: 'pw-record',
        binary: 'pw-record',
        pid: '1001',
      },
      {
        id: 100,
        nodeName: 'Firefox',
        mediaClass: 'Stream/Output/Audio',
        appName: 'Firefox',
        binary: 'firefox',
        pid: '2000',
      },
      {
        id: 101,
        nodeName: 'GameMono',
        mediaClass: 'Stream/Output/Audio',
        appName: 'GameMono',
        binary: 'game',
        pid: '2001',
      },
      {
        id: 121,
        nodeName: 'vesktop',
        mediaClass: 'Stream/Output/Audio',
        appName: 'vesktop',
        binary: 'vesktop',
        pid: '56755',
      },
      {
        id: 136,
        nodeName: 'Chromium',
        mediaClass: 'Stream/Output/Audio',
        appName: 'Chromium',
        binary: '@p2pdesktop',
        pid: '132491',
      },
    ],
    ports: [
      { id: 901, nodeId: 900, direction: 'input', name: 'input_FL', channel: 'FL' },
      { id: 902, nodeId: 900, direction: 'input', name: 'input_FR', channel: 'FR' },
      { id: 110, nodeId: 100, direction: 'output', name: 'output_FL', channel: 'FL' },
      { id: 111, nodeId: 100, direction: 'output', name: 'output_FR', channel: 'FR' },
      { id: 112, nodeId: 101, direction: 'output', name: 'output_MONO', channel: 'MONO' },
      { id: 122, nodeId: 121, direction: 'output', name: 'output_FL', channel: 'FL' },
      { id: 124, nodeId: 121, direction: 'output', name: 'output_FR', channel: 'FR' },
      { id: 137, nodeId: 136, direction: 'output', name: 'output_FL', channel: 'FL' },
      { id: 138, nodeId: 136, direction: 'output', name: 'output_FR', channel: 'FR' },
    ],
    links: [],
  };

  it('links allowed stereo and mono streams while excluding vesktop and @p2pdesktop', () => {
    const plan = computeDesiredSystemLinks(baseGraph, 'salinha-p2p-sys-1000-1', (node) =>
      isEchoExcludedApp({
        appName: node.appName,
        binary: node.binary,
        nodeName: node.nodeName,
        pid: node.pid,
      }),
    );

    expect(plan).toEqual({
      captureNodeFound: true,
      toCreate: [
        { outputPortId: 110, inputPortId: 901 },
        { outputPortId: 111, inputPortId: 902 },
        { outputPortId: 112, inputPortId: 901 },
        { outputPortId: 112, inputPortId: 902 },
      ],
      toRemove: [],
    });
  });

  it('is idempotent on existing links and removes links from excluded nodes', () => {
    const graphWithLinks = {
      ...baseGraph,
      links: [
        { id: 1, outputNodeId: 100, outputPortId: 110, inputNodeId: 900, inputPortId: 901 },
        { id: 2, outputNodeId: 100, outputPortId: 111, inputNodeId: 900, inputPortId: 902 },
        { id: 3, outputNodeId: 121, outputPortId: 122, inputNodeId: 900, inputPortId: 901 },
      ],
    };

    const plan = computeDesiredSystemLinks(graphWithLinks, 'salinha-p2p-sys-1000-1', (node) =>
      isEchoExcludedApp({
        appName: node.appName,
        binary: node.binary,
        nodeName: node.nodeName,
        pid: node.pid,
      }),
    );

    expect(plan).toEqual({
      captureNodeFound: true,
      toCreate: [
        { outputPortId: 112, inputPortId: 901 },
        { outputPortId: 112, inputPortId: 902 },
      ],
      toRemove: [3],
    });
  });

  it('returns captureNodeFound: false when capture node or ports are missing', () => {
    expect(
      computeDesiredSystemLinks(baseGraph, 'missing-node', () => false),
    ).toEqual({
      captureNodeFound: false,
      toCreate: [],
      toRemove: [],
    });
  });
});
