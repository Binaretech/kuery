import configuration from '../../docs/configuration.md?raw';
import guide from '../../docs/guide.md?raw';
import documents from '../../docs/sql-for-documents.md?raw';
import quickstart from '../../docs/quickstart.md?raw';
import readme from '../../README.md?raw';
import type { screenshots } from './screenshots';

const base = import.meta.env.BASE_URL;
export const docsRoot = base + 'docs/';
export const repo = 'https://github.com/Binaretech/kuery';

// Keep GitHub's Markdown files readable on their own. A section can move to a
// different chapter here without changing its public anchor in the repository.
function sections(source: string) {
  const entries = source
    .split(/^#{2,3} /m)
    .slice(1)
    .map((section) => {
      const newline = section.indexOf('\n');
      return [section.slice(0, newline), section.slice(newline).trim()] as const;
    });
  return new Map(entries);
}

const manual = sections(guide);
const intro = sections(readme);
function take(title: string, from = manual) {
  const body = from.get(title);
  if (!body) throw new Error(`Missing documentation section: ${title}`);
  from.delete(title);
  return `## ${title}\n\n${body}`;
}
const fromReadme = (title: string) => take(title, intro);
const withoutTitle = (markdown: string) => markdown.replace(/^# .+\n+/, '');

function chapter(slug: string, title: string, content: string[], image?: keyof typeof screenshots) {
  const text = content.join('\n\n');
  const heading = `## ${title}\n\n`;
  const markdown = text.startsWith(heading) ? text.slice(heading.length) : text;
  return { slug, title, markdown, image, url: docsRoot + (slug ? slug + '/' : '') };
}

export const groups = [
  {
    name: 'Getting started',
    pages: [
      chapter('', 'Your first SQL query', [withoutTitle(quickstart)]),
      chapter('installation', 'Installation', [
        fromReadme('Install a release'),
        fromReadme('Open files and folders from the terminal'),
      ]),
      chapter('workspace', 'Workspace', [
        take('Interface'),
        take('Inspect cell values'),
        take('Context menus'),
      ]),
      chapter('projects', 'Projects', [take('Projects'), take('Recent projects')]),
    ],
  },
  {
    name: 'Working with data',
    pages: [
      chapter(
        'files',
        'Local data files',
        [take('Local data files'), take('SQL over open files')],
        'file-sql.jpg',
      ),
      chapter('editor', 'SQL editor', [
        take('Editor'),
        take('Completions and results'),
        take('Export, history and saved queries'),
      ]),
      chapter(
        'analysis',
        'Plans and profiles',
        [take('Query plans'), take('Profiling results')],
        'profile-overview.jpg',
      ),
      chapter('studio', 'Visualize', [take('Build a chart or pivot table in Visualize')]),
      chapter(
        'writes',
        'Review changes',
        [take('Write mode'), take('Transactions and review'), take('Writing data')],
        'write-review.png',
      ),
      chapter(
        'agents',
        'Agent chat',
        [
          take('Agent chat'),
          take('Ask from the editor'),
          take('Agent commands'),
          take('Agent settings'),
          take('Models and history'),
          take('Tool permissions'),
          take('AI SQL completions'),
          take('Context mentions'),
          take('Review SQL edits'),
          take('Charts from the agent'),
          take('Tabs the agent works in'),
          take('Kuery tools (MCP)'),
          take('Agent Queries'),
        ],
        'agent-chat.png',
      ),
    ],
  },
  {
    name: 'Databases',
    pages: [
      chapter(
        'connections',
        'Connections',
        [fromReadme('Connect to a database'), take('Drivers'), take('SSH tunnels'), take('TLS')],
        'database-browser.jpg',
      ),
      chapter('sql-drivers', 'SQL drivers', [
        take('PostgreSQL'),
        take('MySQL and MariaDB'),
        take('SQL Server'),
        take('SQLite'),
      ]),
      chapter('redis', 'Redis', [take('Redis'), take('Writing to Redis')], 'redis-console.png'),
      chapter('mongodb', 'MongoDB', [
        take('MongoDB'),
        take('Connecting'),
        take('Read-only'),
        take('Browsing'),
        take('Editing documents'),
        take('The console'),
        take('Writing from the console'),
      ]),
      chapter('document-sql', 'SQL for documents', [withoutTitle(documents)]),
      chapter('monitoring', 'Diagrams and activity', [take('Diagrams'), take('Server activity')]),
    ],
  },
  {
    name: 'Reference',
    pages: [
      chapter('configuration', 'Configuration', [withoutTitle(configuration)]),
      chapter('shortcuts', 'Keyboard shortcuts', [
        fromReadme('Shortcuts'),
        take('Commands and shortcuts'),
        take('Customize the keymap'),
      ]),
      chapter('cli', 'Command line', [take('Command line')]),
      chapter('limits', 'Scope and limitations', [fromReadme('Scope and current limitations')]),
      chapter('troubleshooting', 'Troubleshooting', [
        fromReadme('Reporting bugs'),
        take('Crash reports'),
        take('Log messages in a report'),
      ]),
    ],
  },
  {
    name: 'Development',
    pages: [
      chapter('development', 'Build from source', [
        fromReadme('Run from source'),
        take('Development'),
        take('CI'),
      ]),
      chapter('architecture', 'Architecture', [
        take('Layout'),
        take('Driver architecture'),
        take('Reader library'),
        take('Fonts and icons'),
      ]),
    ],
  },
];

if (manual.size) throw new Error(`Unassigned guide sections: ${[...manual.keys()].join(', ')}`);
export const pages = groups.flatMap((group) => group.pages.map((page) => ({ ...page, group: group.name })));

// A fragment in the single-file guide may now point to another static page.
const links: Record<string, string> = {
  '#tls': 'connections/#tls',
  '#sql-server': 'sql-drivers/#sql-server',
  '#query-plans': 'analysis/#query-plans',
  '#server-activity': 'monitoring/#server-activity',
  '#mongodb': 'mongodb/',
  '#write-mode': 'writes/#write-mode',
  '#commands-and-shortcuts': 'shortcuts/#commands-and-shortcuts',
  '#crash-reports': 'troubleshooting/#crash-reports',
  '#development': 'development/#development',
  '#sql-over-open-files': 'files/#sql-over-open-files',
  '#agent-chat': 'agents/',
  '#ai-sql-completions': 'agents/#ai-sql-completions',
  '#charts-from-the-agent': 'agents/#charts-from-the-agent',
  '#build-a-chart-or-pivot-table-in-visualize': 'studio/',
  'sql-for-documents.md': 'document-sql/',
  '../README.md#install-a-release': 'installation/',
  '../README.md#connect-to-a-database': 'connections/',
};

export function resolveLinks(markdown: string) {
  return markdown
    .replace(/\]\(([^)]+)\)/g, (match, href: string) => {
      if (href === 'https://binaretech.github.io/kuery/#download') return `](${base}#download)`;
      if (href.startsWith('https://')) return match;
      const shot = href.match(/^screenshots\/(.+)\.(?:png|jpg)$/);
      if (shot) return `](${base}assets/previews/${shot[1]}.webp)`;
      if (href === '../site/public/examples/orders.csv') return `](${base}examples/orders.csv)`;
      const config = href.match(/^(?:docs\/)?configuration\.md(#.*)?$/);
      if (config) return `](${docsRoot}configuration/${config[1] ?? ''})`;
      const target = links[href.replace(/^(?:docs\/)?guide\.md/, '')];
      if (target) return `](${docsRoot}${target})`;
      if (href.startsWith('#')) return match;
      return `](${repo}/blob/main/${href})`;
    })
    .replace('```rust,ignore', '```rust');
}
