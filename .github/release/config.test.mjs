import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { Writable } from 'node:stream';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { getLogger, resolveConfig } from '@semantic-release/core';
import config from '../../release.config.mjs';

const cwd = fileURLToPath(new URL('../..', import.meta.url));
const quiet = () => new Writable({ write(_chunk, _encoding, done) { done(); } });
const context = { cwd, env: {}, stdout: quiet(), stderr: quiet() };
context.logger = getLogger(context);
const { options, plugins } = await resolveConfig(context, {
  ...config, repositoryUrl: 'https://github.com/cmeister2/evenflow.git',
}, { buildPlugins: true });

test('release analysis uses the explicitly resolved project plugins', () => {
  const require = createRequire(import.meta.url);
  for (const name of ['@semantic-release/commit-analyzer', '@semantic-release/release-notes-generator']) {
    const resolved = require.resolve(name);
    assert.ok(config.plugins.some((entry) => Array.isArray(entry) && entry[0] === resolved),
      `Missing explicitly resolved release plugin: ${name}`);
  }
});

for (const [message, expected] of [
  ['fix: preserve source ranges', 'patch'],
  ['feat: add an opinionated lint', 'minor'],
  ['feat!: change the rule configuration', 'major'],
  ['docs: explain flow comments', undefined],
  ['ci: configure semantic-release', undefined],
]) {
  test(`configured analyzer classifies ${message}`, async () => {
    const result = await plugins.analyzeCommits({
      ...context, options, commits: [{ hash: 'a'.repeat(40), message }],
    });
    assert.equal(result, expected);
  });
}

test('configured notes generator uses the Conventional Commits preset and version links', async () => {
  const notes = await plugins.generateNotes({
    ...context, options,
    commits: [{ hash: 'a'.repeat(40), message: 'fix: preserve source ranges' }],
    lastRelease: { gitTag: '1.0.0', gitHead: 'b'.repeat(40) },
    nextRelease: { version: '1.0.1', gitTag: '1.0.1', gitHead: 'a'.repeat(40) },
  });
  assert.match(notes, /preserve source ranges/);
  assert.ok(notes.includes('https://github.com/cmeister2/evenflow/compare/1.0.0...1.0.1'));
});

test('the configured publication guard loads through semantic-release before tagging', async () => {
  await assert.rejects(plugins.verifyRelease({
    ...context, options, nextRelease: { version: '9999.0.0', gitHead: 'c'.repeat(40) },
  }), (error) => error.errors?.some((failure) => failure.pluginName === './.github/release/plugin.mjs'));
});
