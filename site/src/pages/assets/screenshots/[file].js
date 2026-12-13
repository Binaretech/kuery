import { readFile } from 'node:fs/promises';
import { screenshots } from '../../../screenshots';

// Generate the existing public URLs from the originals used in the README.
export function getStaticPaths() {
  return Object.keys(screenshots).map(file => ({ params: { file } }));
}

export async function GET({ params: { file } }) {
  const data = await readFile(`../docs/screenshots/${file}`);
  return new Response(data, {
    headers: { 'Content-Type': file.endsWith('.png') ? 'image/png' : 'image/jpeg' },
  });
}
