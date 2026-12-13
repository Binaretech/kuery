import { pages } from '../../docs';

// Fetched only when search opens. Keep article text out of the JS bundle.
export function GET() {
  return Response.json(
    pages.map(({ title, url, group, markdown }) => ({
      title,
      url,
      group,
      text: markdown
        .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
        .replace(/[`#*|]/g, '')
        .replace(/\s+/g, ' ')
        .trim(),
    })),
  );
}
