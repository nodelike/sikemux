// Play needs a number that grows with every upload: 0.5.0-nightly.3 is 500003, and 0.5.0 itself is 500999.
// The iPhone app's build number uses the same scheme, so both platforms tell a nightly from a stable release.

export function versionCode(version, base) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-nightly\.(\d+))?$/.exec(version);
  if (!match) {
    throw new Error(`${version} is not a version like 0.5.0 or 0.5.0-nightly.3`);
  }
  const [major, minor, patch] = match.slice(1, 4).map(Number);
  const nightly = match[4] === undefined ? null : Number(match[4]);
  if (base !== undefined && `${major}.${minor}.${patch}` !== base) {
    throw new Error(
      `${version} is not a release of ${base}, the version in mobile/ios/project.yml`,
    );
  }
  if (minor > 99 || patch > 99 || (nightly !== null && nightly > 998)) {
    throw new Error(`${version} does not fit the version code scheme`);
  }
  return major * 10_000_000 + minor * 100_000 + patch * 1000 + (nightly ?? 999);
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [version, base] = process.argv.slice(2);
  if (!version) {
    console.error("usage: version-code.mjs <version> [base]");
    process.exit(2);
  }
  console.log(versionCode(version, base));
}
