// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { StreamTile } from './StreamTile';

const fakeStream = { getTracks: () => [] } as unknown as MediaStream;

beforeAll(() => {
  vi.spyOn(window.HTMLMediaElement.prototype, 'play').mockResolvedValue(undefined);
  vi.spyOn(window.HTMLMediaElement.prototype, 'pause').mockImplementation(() => {});
});

afterEach(() => cleanup());

const baseProps = {
  volume: 0.8,
  muted: false,
  isFocused: false,
  canFocus: false,
};

describe('StreamTile', () => {
  it('shows an idle dot and a failure message when the stream never arrived', () => {
    const { container } = render(
      <StreamTile
        {...baseProps}
        id="peer-1"
        label="Alice"
        stream={null}
        isLocal={false}
        statusText="Falha na conexão"
        statusKind="error"
        onVolumeChange={vi.fn()}
        onToggleMute={vi.fn()}
        onHide={vi.fn()}
      />,
    );
    expect(container.querySelector('.idle-dot')).toBeTruthy();
    expect(screen.getByText(/Não foi possível receber esta transmissão de Alice/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Ocultar transmissão de Alice' })).toBeTruthy();
  });

  it('disables the volume slider while muted and labels it with the peer name', () => {
    const { rerender } = render(
      <StreamTile
        {...baseProps}
        id="peer-1"
        label="Alice"
        stream={fakeStream}
        isLocal={false}
        onVolumeChange={vi.fn()}
        onToggleMute={vi.fn()}
      />,
    );
    const slider = screen.getByLabelText('Volume de Alice') as HTMLInputElement;
    expect(slider.disabled).toBe(false);
    expect(slider.getAttribute('aria-valuetext')).toBe('80%');

    rerender(
      <StreamTile
        {...baseProps}
        id="peer-1"
        label="Alice"
        stream={fakeStream}
        isLocal={false}
        muted
        onVolumeChange={vi.fn()}
        onToggleMute={vi.fn()}
      />,
    );
    expect((screen.getByLabelText('Volume de Alice') as HTMLInputElement).disabled).toBe(true);
  });

  it('exposes pressed state on the local preview toggle', () => {
    render(
      <StreamTile
        {...baseProps}
        id="local"
        label="Você (Você)"
        stream={fakeStream}
        isLocal
        volume={1}
      />,
    );
    const toggle = screen.getByRole('button', { name: 'Ocultar prévia de Você (Você)' });
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(toggle);
    expect(
      screen
        .getByRole('button', { name: 'Mostrar prévia de Você (Você)' })
        .getAttribute('aria-pressed'),
    ).toBe('true');
  });
});
