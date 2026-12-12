import { readFileSync } from 'node:fs';

function deny(reason) {
  process.stdout.write(JSON.stringify({ decision: 'deny', reason }) + '\n');
  process.exit(0);
}

function allow() {
  process.stdout.write(JSON.stringify({ decision: 'allow' }) + '\n');
  process.exit(0);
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

const commandLine = payload?.toolCall?.args?.CommandLine;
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
];

for (const rule of destructiveGitRules) {
  if (rule.pattern.test(commandLine)) {
    deny(rule.reason);
  }
}

const envReadPattern =
  /(?:^|[;&|(\s])(?:cat|head|tail|less|more|bat|sed|awk|grep|rg|source|\.)\b[^\n;&|]*(?:^|\s|\/)\.env(?:\.local)?(?:\s|$|[;&|])/i;

if (envReadPattern.test(commandLine)) {
  deny('Bloqueado: leitura ou carregamento direto de .env/.env.local pode expor segredos.');
}

allow();
