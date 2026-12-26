import React, { useState, useMemo } from 'react';
import { Icon } from './Icon';

interface CodeBlockProps {
  code: string;
  language?: string;
}

const KEYWORDS = new Set([
  'const', 'let', 'var', 'function', 'async', 'await', 'return', 'if', 'else', 'elif',
  'for', 'while', 'loop', 'break', 'continue', 'switch', 'case', 'default', 'match',
  'fn', 'pub', 'struct', 'enum', 'impl', 'trait', 'use', 'mod', 'crate', 'mut', 'ref',
  'import', 'export', 'from', 'as', 'def', 'class', 'extends', 'implements', 'interface',
  'type', 'try', 'catch', 'finally', 'throw', 'raise', 'except', 'with', 'new', 'in', 'of',
  'true', 'false', 'null', 'undefined', 'None', 'True', 'False', 'Some', 'Ok', 'Err',
  'self', 'Self', 'this', 'super', 'sudo', 'echo', 'cd', 'export',
]);

function highlightCodeLine(line: string, lang?: string): React.ReactNode[] {
  if (!line) return [' '];
  const lowerLang = (lang || '').toLowerCase();
  const hashComment = lowerLang === 'python' || lowerLang === 'py' || lowerLang === 'bash' || lowerLang === 'sh' || lowerLang === 'zsh' || lowerLang === 'yaml' || lowerLang === 'yml' || lowerLang === 'toml';
  const tokens: React.ReactNode[] = [];
  let i = 0;
  let key = 0;

  while (i < line.length) {
    // Line comments
    if (
      (line[i] === '/' && line[i + 1] === '/') ||
      (hashComment && line[i] === '#') ||
      (lowerLang === 'sql' && line[i] === '-' && line[i + 1] === '-')
    ) {
      tokens.push(
        <span key={key++} style={{ color: '#6b7280', fontStyle: 'italic' }}>
          {line.slice(i)}
        </span>
      );
      break;
    }

    // Strings ("...", '...', `...`)
    if (line[i] === '"' || line[i] === "'" || line[i] === '`') {
      const quote = line[i];
      let j = i + 1;
      while (j < line.length) {
        if (line[j] === '\\') {
          j += 2;
          continue;
        }
        if (line[j] === quote) {
          j++;
          break;
        }
        j++;
      }
      tokens.push(
        <span key={key++} style={{ color: '#a5d6a7' }}>
          {line.slice(i, j)}
        </span>
      );
      i = j;
      continue;
    }

    // Numbers
    if (/[0-9]/.test(line[i]) && (i === 0 || !/[a-zA-Z0-9_]/.test(line[i - 1]))) {
      let j = i;
      while (j < line.length && /[0-9a-fA-FxXoObB._]/.test(line[j])) j++;
      tokens.push(
        <span key={key++} style={{ color: '#f7b97e' }}>
          {line.slice(i, j)}
        </span>
      );
      i = j;
      continue;
    }

    // Identifiers & keywords
    if (/[a-zA-Z_$]/.test(line[i])) {
      let j = i;
      while (j < line.length && /[a-zA-Z0-9_$]/.test(line[j])) j++;
      const word = line.slice(i, j);
      const nextChar = line[j];
      if (KEYWORDS.has(word)) {
        tokens.push(
          <span key={key++} style={{ color: '#c084fc', fontWeight: 500 }}>
            {word}
          </span>
        );
      } else if (nextChar === '(') {
        tokens.push(
          <span key={key++} style={{ color: '#7dd3fc' }}>
            {word}
          </span>
        );
      } else if (/^[A-Z][a-zA-Z0-9_]*$/.test(word)) {
        tokens.push(
          <span key={key++} style={{ color: '#5eead4' }}>
            {word}
          </span>
        );
      } else {
        tokens.push(word);
      }
      i = j;
      continue;
    }

    // Punctuation / operators
    let j = i;
    while (
      j < line.length &&
      !/[a-zA-Z0-9_$"'\s`/]/.test(line[j]) &&
      !(hashComment && line[j] === '#')
    ) {
      j++;
    }
    if (j === i) j++;
    tokens.push(
      <span key={key++} style={{ color: 'var(--gc-text-muted)' }}>
        {line.slice(i, j)}
      </span>
    );
    i = j;
  }

  return tokens;
}

export const CodeBlock: React.FC<CodeBlockProps> = ({ code, language }) => {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    navigator.clipboard.writeText(code);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  };

  const displayLang = (language || 'code').toUpperCase();
  const lines = useMemo(() => code.split('\n'), [code]);

  return (
    <div
      className="code-block-wrapper squircle-md my-3"
      style={{
        borderRadius: 'var(--gc-radius-md)',
        border: '1px solid var(--gc-border)',
        background: 'var(--gc-surface-sunken)',
        overflow: 'hidden',
        boxShadow: 'var(--gc-shadow-sm)',
      }}
    >
      <div
        className="code-block-header flex justify-between items-center px-3 py-1.5"
        style={{
          background: 'var(--gc-surface)',
          borderBottom: '1px solid var(--gc-border)',
        }}
      >
        <div className="flex items-center gap-2">
          <Icon name="code" size={13} className="text-accent" />
          <span className="text-mono text-[11px] font-semibold text-[var(--gc-text)] tracking-wider">
            {displayLang}
          </span>
          <span className="text-mono text-[10px] text-[var(--gc-text-dim)]">
            {lines.length} {lines.length === 1 ? 'line' : 'lines'}
          </span>
        </div>
        <button
          type="button"
          onClick={handleCopy}
          className="btn btn-ghost squircle-sm flex items-center gap-1.5"
          style={{
            fontSize: '11px',
            padding: '3px 9px',
            borderRadius: 'var(--gc-squircle-sm)',
            background: copied ? 'var(--gc-success-muted)' : 'var(--gc-surface-elevated)',
            color: copied ? 'var(--gc-success)' : 'var(--gc-text-muted)',
            border: '1px solid var(--gc-border)',
            cursor: 'pointer',
            transition: 'all 0.18s var(--gc-ease-g2)',
          }}
        >
          {copied ? <Icon name="check" size={13} className="text-success" /> : <Icon name="content_copy" size={13} />}
          <span>{copied ? 'Copied' : 'Copy'}</span>
        </button>
      </div>
      <div
        className="code-block-content flex overflow-x-auto text-[12.5px] leading-relaxed p-3"
        style={{ fontFamily: 'var(--gc-font-mono)' }}
      >
        <div className="select-none pr-3 text-right text-[var(--gc-text-dim)] border-r border-[var(--gc-border)] mr-3 opacity-50 font-mono text-[11.5px] leading-relaxed">
          {lines.map((_, idx) => (
            <div key={idx}>{idx + 1}</div>
          ))}
        </div>
        <pre className="flex-1 font-mono text-[var(--gc-text)] m-0 p-0 overflow-x-auto">
          <code>
            {lines.map((line, idx) => (
              <div key={idx}>{highlightCodeLine(line, language)}</div>
            ))}
          </code>
        </pre>
      </div>
    </div>
  );
};
