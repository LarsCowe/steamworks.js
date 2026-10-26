const assert = require('node:assert/strict');
const path = require('node:path');
const { test } = require('node:test');

// Load the freshly built addon directly. Never call init(), require the index
// wrapper, or give this process a Steam session. Every exercised method must
// reject before an SDK call. Missing artifact input fails instead of skipping.
const addonPath = process.env.STEAMWORKS_TEST_ADDON;
if (!addonPath) throw new Error('STEAMWORKS_TEST_ADDON must identify the freshly built native addon');
const { leaderboard } = require(path.resolve(addonPath));

test('generated async exports reject through Promises without an initialized Steam client', async () => {
    const finding = leaderboard.find('ultimate.real.e27.r1');
    const downloading = leaderboard.download(1n, { scope: 'aroundUser', start: -49, end: 50 });
    const uploading = leaderboard.upload(1n, 73, Object.freeze([1, 1, 7, 1]));

    assert.ok(finding instanceof Promise);
    assert.ok(downloading instanceof Promise);
    assert.ok(uploading instanceof Promise);
    await Promise.all([
        assert.rejects(finding, /Steam client session ended/),
        assert.rejects(downloading, /Steam client session ended/),
        assert.rejects(uploading, /Steam client session ended/),
    ]);
});

test('generated synchronous persona exports fail closed without initializing Steam', () => {
    assert.throws(() => leaderboard.personaName(1n), /Steam client session ended/);
    assert.throws(() => leaderboard.requestUserInformation(1n), /Steam client session ended/);
});

test('generated BigInt conversion preserves an out-of-range identifier for rejection', async () => {
    const result = leaderboard.download(1n << 64n, { scope: 'global', start: 1, end: 100 });

    await assert.rejects(result, /positive lossless uint64/);
});

test('native input validation remains reachable through the generated addon', async () => {
    const invalidName = leaderboard.find('invalid board name');
    const oversizedDetails = leaderboard.upload(1n, 73, new Array(65).fill(1));

    await Promise.all([
        assert.rejects(invalidName, /Invalid leaderboard name/),
        assert.rejects(oversizedDetails, /Too many leaderboard details/),
    ]);
});
