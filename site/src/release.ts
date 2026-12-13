// Local previews without a tag point to the latest release on GitHub.
export const tag = process.env.KUERY_TAG;
export const releases = 'https://github.com/Binaretech/kuery/releases';
export const platforms = [
  {
    name: 'macOS',
    file: `kuery-${tag}-universal-apple-darwin.dmg`,
    extension: '.dmg',
    instructions:
      'Universal app for Apple silicon and Intel. Open the disk image and drag Kuery onto Applications.',
  },
  {
    name: 'Windows',
    file: `kuery-${tag}-x86_64-pc-windows-msvc.zip`,
    extension: '.zip',
    instructions: 'x64 build. Unzip it and run kuery.exe.',
  },
  {
    name: 'Linux',
    file: `kuery-${tag}-x86_64-unknown-linux-gnu.tar.gz`,
    extension: '.tar.gz',
    instructions: 'x86_64 build for glibc systems. Extract it and run ./kuery.',
  },
];

// Check the same filenames the template renders before publishing to Pages.
if (process.env.KUERY_ASSETS !== undefined) {
  const assets = new Set(process.env.KUERY_ASSETS.split('\n'));
  for (const file of [...platforms.map((platform) => platform.file), 'SHA256SUMS']) {
    if (!assets.has(file)) throw new Error(`Release ${tag} has no ${file}`);
  }
}
