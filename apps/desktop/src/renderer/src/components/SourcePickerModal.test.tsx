// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { SourcePickerModal } from './SourcePickerModal';
import { AUDIO_MODE_KEY, QUALITY_KEY } from '../storage/preferences';

const AUDIO_INFO = {
  platform: 'linux' as const,
  captureMethod: 'pcm-ipc' as const,
  supportsSystemAudio: true,
  supportsAppIsolation: true,
  defaultSinkName: 'alsa_output.test',
  apps: [],
};

function stubElectronAPI(overrides: Record<string, unknown> = {}) {
  const api = {
    listVideoSources: vi.fn(async () => []),
    listAudioSources: vi.fn(async () => AUDIO_INFO),
    ...overrides,
  };
  Object.defineProperty(window, 'electronAPI', { value: api, configurable: true });
  return api;
}

describe('SourcePickerModal', () => {
  afterEach(() => {
    cleanup();
    window.localStorage.clear();
    Reflect.deleteProperty(window, 'electronAPI');
  });

  it('shows a load error instead of an empty source list when listing fails', async () => {
    stubElectronAPI({
      listVideoSources: vi.fn(async () => {
        throw new Error('capturer indisponível');
      }),
    });

    render(<SourcePickerModal isOpen onClose={vi.fn()} onConfirm={vi.fn()} />);

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('capturer indisponível');
  });

  it('closes on Escape', async () => {
    stubElectronAPI();
    const onClose = vi.fn();
    render(<SourcePickerModal isOpen onClose={onClose} onConfirm={vi.fn()} />);
    await screen.findByText('Nenhuma fonte disponível nesta aba.');

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('confirming a selection reports it, shows the window icon and persists preferences', async () => {
    stubElectronAPI({
      listVideoSources: vi.fn(async () => [
        {
          id: 'screen:1',
          name: 'Tela principal',
          kind: 'screen',
          thumbnailDataUrl: 'data:image/jpeg;base64,thumb',
          iconDataUrl: 'data:image/png;base64,icon',
        },
      ]),
    });
    const onConfirm = vi.fn();

    const { container } = render(
      <SourcePickerModal isOpen onClose={vi.fn()} onConfirm={onConfirm} />,
    );
    const tile = await screen.findByRole('button', { name: /Tela principal/ });
    expect(container.querySelector('img.source-icon')).toBeTruthy();

    fireEvent.click(tile);
    fireEvent.click(screen.getByRole('button', { name: /Iniciar Transmissão/ }));

    await waitFor(() => expect(onConfirm).toHaveBeenCalledTimes(1));
    expect(onConfirm).toHaveBeenCalledWith(
      expect.objectContaining({
        videoSource: expect.objectContaining({ id: 'screen:1' }),
        quality: '720p30',
      }),
    );
    expect(window.localStorage.getItem(QUALITY_KEY)).toBe('720p30');
    expect(window.localStorage.getItem(AUDIO_MODE_KEY)).toBe('system');
  });

  it('filters sources by the search box (diacritic-insensitive)', async () => {
    stubElectronAPI({
      listVideoSources: vi.fn(async () => [
        {
          id: 'screen:1',
          name: 'Tela principal',
          kind: 'screen',
          thumbnailDataUrl: 'data:image/jpeg;base64,a',
        },
        {
          id: 'screen:2',
          name: 'Monitor Secundário',
          kind: 'screen',
          thumbnailDataUrl: 'data:image/jpeg;base64,b',
        },
      ]),
    });
    render(<SourcePickerModal isOpen onClose={vi.fn()} onConfirm={vi.fn()} />);
    await screen.findByRole('button', { name: /Tela principal/ });

    fireEvent.change(screen.getByLabelText('Buscar fontes pelo nome'), {
      target: { value: 'secundario' },
    });

    expect(screen.queryByRole('button', { name: /Tela principal/ })).toBeNull();
    expect(screen.getByRole('button', { name: /Monitor Secundário/ })).toBeTruthy();
  });

  it('double-clicking a tile selects and confirms immediately', async () => {
    stubElectronAPI({
      listVideoSources: vi.fn(async () => [
        {
          id: 'screen:9',
          name: 'Tela grande',
          kind: 'screen',
          thumbnailDataUrl: 'data:image/jpeg;base64,x',
        },
      ]),
    });
    const onConfirm = vi.fn();
    render(<SourcePickerModal isOpen onClose={vi.fn()} onConfirm={onConfirm} />);
    const tile = await screen.findByRole('button', { name: /Tela grande/ });

    fireEvent.doubleClick(tile);

    await waitFor(() => expect(onConfirm).toHaveBeenCalledTimes(1));
    expect(onConfirm).toHaveBeenCalledWith(
      expect.objectContaining({
        videoSource: expect.objectContaining({ id: 'screen:9' }),
      }),
    );
  });

  it('preserves a manually chosen audio mode when reselecting a source', async () => {
    stubElectronAPI({
      listVideoSources: vi.fn(async () => [
        {
          id: 'screen:1',
          name: 'Tela principal',
          kind: 'screen',
          thumbnailDataUrl: 'data:image/jpeg;base64,a',
        },
      ]),
      listAudioSources: vi.fn(async () => ({
        ...AUDIO_INFO,
        apps: [{ index: 7, appName: 'Firefox', mediaName: '', pid: '42', binary: 'firefox' }],
      })),
    });
    const onConfirm = vi.fn();
    render(<SourcePickerModal isOpen onClose={vi.fn()} onConfirm={onConfirm} />);
    const tile = await screen.findByRole('button', { name: /Tela principal/ });

    // Manual choice: isolated app audio + Firefox.
    fireEvent.click(screen.getByText('Áudio isolado por aplicativo'));
    fireEvent.change(screen.getByLabelText(/Aplicativo com áudio ativo/), {
      target: { value: '7' },
    });
    // Reselecting the screen must not override the manual choice back to system.
    fireEvent.click(tile);
    fireEvent.click(screen.getByRole('button', { name: /Iniciar Transmissão/ }));

    await waitFor(() => expect(onConfirm).toHaveBeenCalledTimes(1));
    expect(onConfirm).toHaveBeenCalledWith(
      expect.objectContaining({ audioMode: 'app', appIndex: 7, appName: 'Firefox' }),
    );
  });
});
