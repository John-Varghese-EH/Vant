import React, { useEffect, useState } from 'react';
import { getTunnelQrDataUrl } from '../../lib/tauri';
import { Icon } from './Icon';
import { Modal } from './Modal';
import { Button } from './Button';

interface TunnelQrPreviewProps {
  url: string;
  compact?: boolean;
}

export const TunnelQrPreview: React.FC<TunnelQrPreviewProps> = ({ url, compact = false }) => {
  const [dataUrl, setDataUrl] = useState<string | null>(null);
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let cancelled = false;
    if (!url) {
      setDataUrl(null);
      return;
    }
    getTunnelQrDataUrl(url)
      .then(res => {
        if (!cancelled) setDataUrl(res);
      })
      .catch(() => {
        if (!cancelled) setDataUrl(null);
      });
    return () => {
      cancelled = true;
    };
  }, [url]);

  if (!dataUrl) return null;

  const handleCopyUrl = () => {
    navigator.clipboard.writeText(url);
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  return (
    <>
      {compact ? (
        <button
          type="button"
          onClick={() => setExpanded(true)}
          className="group relative flex items-center gap-2.5 p-2 rounded-xl border border-[var(--gc-border)] bg-[var(--gc-surface)] hover:border-[var(--gc-border-focus)] transition-all cursor-pointer w-full text-left"
          title="Click to enlarge scannable QR code"
        >
          <img
            src={dataUrl}
            alt="Tunnel QR Code"
            className="w-12 h-12 rounded-lg shrink-0 object-contain"
          />
          <div className="min-w-0 flex-1">
            <div className="text-[11.5px] font-semibold text-[var(--gc-text)] flex items-center gap-1">
              <span>Scan to Pair</span>
              <Icon name="open_in_full" size={11} className="text-[var(--gc-text-dim)] group-hover:text-accent transition-colors" />
            </div>
            <div className="text-[10.5px] text-[var(--gc-text-muted)] truncate">
              Open camera on phone or second laptop
            </div>
          </div>
        </button>
      ) : (
        <div className="flex flex-col sm:flex-row items-center gap-4 p-3.5 rounded-2xl border border-[var(--gc-border)] bg-[var(--gc-surface)]">
          <button
            type="button"
            onClick={() => setExpanded(true)}
            className="p-1.5 rounded-2xl border border-[var(--gc-border)] bg-[var(--gc-surface-elevated)] hover:border-[var(--gc-border-focus)] transition-all cursor-pointer shrink-0 group"
            title="Click to enlarge QR code"
          >
            <img
              src={dataUrl}
              alt="Tunnel QR Code"
              className="w-28 h-28 rounded-xl object-contain"
            />
          </button>
          <div className="flex flex-col gap-1.5 min-w-0 text-center sm:text-left">
            <div className="text-[12.5px] font-semibold text-[var(--gc-text)]">
              Scan with Another Device
            </div>
            <p className="text-[11.5px] text-[var(--gc-text-muted)] leading-relaxed">
              Point your phone or second laptop camera at this Visual QR to open the encrypted gateway directly.
            </p>
            <div className="flex items-center justify-center sm:justify-start gap-2 mt-1">
              <Button size="sm" variant="ghost" onClick={() => setExpanded(true)}>
                <Icon name="qr_code_2" size={14} />
                <span>Enlarge QR</span>
              </Button>
              <Button size="sm" variant="ghost" onClick={handleCopyUrl}>
                <Icon name={copied ? 'check' : 'content_copy'} size={13} />
                <span>{copied ? 'Copied' : 'Copy Link'}</span>
              </Button>
            </div>
          </div>
        </div>
      )}

      <Modal
        open={expanded}
        onClose={() => setExpanded(false)}
        title="Scan Tunnel QR"
        footer={
          <div className="flex items-center justify-between w-full gap-2">
            <Button size="sm" variant="ghost" onClick={handleCopyUrl}>
              <Icon name={copied ? 'check' : 'content_copy'} size={13} />
              <span>{copied ? 'Copied Link' : 'Copy Tunnel Link'}</span>
            </Button>
            <Button size="sm" variant="primary" onClick={() => setExpanded(false)}>
              Done
            </Button>
          </div>
        }
      >
        <div className="flex flex-col items-center gap-3 py-2">
          <div className="p-2.5 rounded-3xl border border-[var(--gc-border)] bg-[var(--gc-surface-elevated)] shadow-lg">
            <img
              src={dataUrl}
              alt="Tunnel QR Code"
              className="w-72 h-72 rounded-2xl object-contain"
            />
          </div>
          <p className="text-[11.5px] font-mono text-[var(--gc-text-muted)] text-center break-all max-w-xs">
            {url}
          </p>
        </div>
      </Modal>
    </>
  );
};
