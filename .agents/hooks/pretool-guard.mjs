import { readFileSync } from 'node:fs';

function deny(reason) {
  process.stdout.write(JSON.stringify({ decision: 'deny', reason }) + '\n');
  process.exit(0);
}

function allow() {
  process.stdout.write(JSON.stringify({ decision: 'allow' }) + '\n');
  process.exit(0);
}

function isBlockedEnvPath(rawValue) {
  if (typeof rawValue !== 'string') {
    return false;
  }
  let cleaned = rawValue.trim().replace(/^["'`]+|["'`]+$/g, '');
  cleaned = cleaned.replace(/^-{1,2}[a-zA-Z0-9_-]+[=:]/, '').replace(/^["'`]+|["'`]+$/g, '');
  if (!cleaned) {
    return false;
  }
  const base = cleaned.split(/[\\/]/).pop()?.toLowerCase() ?? '';
  return base === '.env' || (base.startsWith('.env.') && !base.endsWith('.example'));
}

let raw = '';
try {
  raw = readFileSync(0, 'utf8');
} catch {
  allow();
}

let payload;
try {
  payload = JSON.parse(raw);
} catch {
  allow();
}

const toolName = payload?.toolCall?.name;
const args = payload?.toolCall?.args ?? {};

if (toolName === 'read_file') {
  const filePath = args.Path ?? args.path;
  if (isBlockedEnvPath(filePath)) {
    deny(
      'Bloqueado: leitura direta de arquivos .env pode expor segredos (use .env.example para referência).',
    );
  }
  allow();
}

const commandLine = args.CommandLine;
if (typeof commandLine !== 'string' || commandLine.trim() === '') {
  allow();
}

const destructiveGitRules = [
  {
    pattern: /\bgit\s+(?:[^\n;&|]*\s)?reset\s+--hard\b/i,
    reason: 'Bloqueado: "git reset --hard" pode descartar alterações não integradas.',
  },
  {
    pattern: /\bgit\s+(?:[^\n;&|]*\s)?clean\b[^\n;&|]*(?:\s-[a-zA-Z]*f|\s--force\b)/i,
    reason: 'Bloqueado: "git clean -f/--force" remove arquivos não rastreados.',
  },
  {
    pattern: /\bgit\s+(?:[^\n;&|]*\s)?checkout\s+--\s+\.(?:\s|$|[;&|])/i,
    reason: 'Bloqueado: "git checkout -- ." descarta alterações locais em massa.',
  },
  {
    pattern:
      /\bgit\s+(?:[^\n;&|]*\s)?push\b[^\n;&|]*(?:\s-f\b|\s--force\b|\s--force-with-lease\b)/i,
    reason: 'Bloqueado: force push exige autorização explícita.',
  },
  {
    pattern: /\bgit\s+(?:[^\n;&|]*\s)?push\b[^\n;&|]*\s\+[^\s;&|]+/i,
    reason: 'Bloqueado: force push por refspec (+...) exige autorização explícita.',
  },
];

for (const rule of destructiveGitRules) {
  if (rule.pattern.test(commandLine)) {
    deny(rule.reason);
  }
}

const readCommandPattern =
  /^\s*(?:&\s*)?(?:(?:cat|head|tail|less|more|bat|sed|awk|grep|rg|source|get-content|gc|type|select-string|sls|findstr)\b|\.(?=\s))/i;

for (const segment of commandLine.split(/\r?\n|&&|\|\||[;|&]/)) {
  if (!readCommandPattern.test(segment)) {
    continue;
  }
  const tokens = segment.match(/(?:[^\s"';&|()]+|"[^"]*"|'[^']*')/g) ?? [];
  for (let i = 1; i < tokens.length; i++) {
    if (isBlockedEnvPath(tokens[i])) {
      deny(
        'Bloqueado: leitura ou carregamento direto de arquivos .env pode expor segredos (use .env.example para referência).',
      );
    }
  }
}

allow();
