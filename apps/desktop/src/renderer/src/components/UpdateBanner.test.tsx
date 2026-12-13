// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { UpdateBanner } from './UpdateBanner';

describe('UpdateBanner', () => {
  afterEach(() => cleanup());
  it('renders nothing when idle', () => {
    const { container } = render(
      <UpdateBanner
        status={{ state: 'idle' }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={vi.fn()}
        onRetry={vi.fn()}
        onOpenReleases={vi.fn()}
        onDismiss={vi.fn()}
      />,
    );
    expect(container.textContent).toBe('');
  });

  it('announces an available version while it downloads automatically', () => {
    const onOpenReleases = vi.fn();
    render(
      <UpdateBanner
        status={{ state: 'available', version: '0.4.0' }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={vi.fn()}
        onRetry={vi.fn()}
        onOpenReleases={onOpenReleases}
        onDismiss={vi.fn()}
      />,
    );

    expect(screen.getByRole('status').textContent).toContain('v0.4.0');
    expect(screen.getByRole('status').textContent).toContain('Iniciando download');
    expect(screen.getByRole('progressbar')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Baixar manualmente' }));
    expect(onOpenReleases).toHaveBeenCalledTimes(1);
  });

  it('shows install action when downloaded and wires the click', () => {
    const onInstall = vi.fn();
    const onDismiss = vi.fn();
    const { container } = render(
      <UpdateBanner
        status={{ state: 'downloaded', version: '0.4.0' }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={onInstall}
        onRetry={vi.fn()}
        onOpenReleases={vi.fn()}
        onDismiss={onDismiss}
      />,
    );
    expect(container.textContent).toContain('v0.4.0 pronta');
    fireEvent.click(screen.getByRole('button', { name: /Reiniciar e Atualizar/ }));
    expect(onInstall).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Agora não' }));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('renders nothing while checking (topbar button already shows it)', () => {
    const { container } = render(
      <UpdateBanner
        status={{ state: 'checking', manual: true }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={vi.fn()}
        onRetry={vi.fn()}
        onOpenReleases={vi.fn()}
        onDismiss={vi.fn()}
      />,
    );
    expect(container.textContent).toBe('');
  });

  it('shows retry/manual actions and dismiss only without a known version', () => {
    const onDismiss = vi.fn();
    const onRetry = vi.fn();
    const { rerender } = render(
      <UpdateBanner
        status={{ state: 'error', message: 'rede indisponível', manual: true }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={vi.fn()}
        onRetry={onRetry}
        onOpenReleases={vi.fn()}
        onDismiss={onDismiss}
      />,
    );
    expect(screen.getByText(/Erro ao verificar atualizações: rede indisponível/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Tentar novamente' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Fechar' }));
    expect(onDismiss).toHaveBeenCalledTimes(1);

    rerender(
      <UpdateBanner
        status={{ state: 'error', message: 'falha no download', version: '0.4.0' }}
        currentVersion="0.3.1"
        installing={false}
        onInstall={vi.fn()}
        onRetry={vi.fn()}
        onOpenReleases={vi.fn()}
        onDismiss={onDismiss}
      />,
    );
    expect(screen.getByText(/falhou ao baixar: falha no download/)).toBeTruthy();
    // Dismiss is available even with a known version now.
    fireEvent.click(screen.getByRole('button', { name: 'Fechar' }));
    expect(onDismiss).toHaveBeenCalledTimes(2);
  });
});
