const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const {test} = require('node:test');

const script = fs.readFileSync(path.join(__dirname, '../assets/player-resolution/erome.js'), 'utf8');

function open(robots, videos, originalSrc) {
    const reports = [], listeners = new Map();
    let replacement;
    const frame = {
        querySelector: selector => selector === 'video' ? original : replacement,
        replaceChildren: video => { replacement = video; },
    };
    const group = {scrollIntoView() {}, querySelector: selector => originalSrc && selector === '.video' ? frame : null};
    const original = {
        id: 'fixtureClip',
        matches: tag => tag === 'video',
        closest: selector => selector === '.media-group' ? group : null,
        querySelectorAll: () => [{src: originalSrc}],
    };
    for (const [id, currentSrc] of videos) {
        videos[videos.findIndex(row => row[0] === id)] = {
            id, currentSrc, duration: 60, currentTime: 0.1, paused: false, seeking: false,
            matches: tag => tag === 'video', closest: query => query === '.media-group' ? group : null,
            seekable: {length: 1, start: () => 0, end: () => 60},
        };
    }
    vm.runInNewContext(script, {
        location: {pathname: '/a/fixtureAlbum'}, URL,
        document: {
            querySelector: () => ({content: robots}),
            querySelectorAll: selector => {
                if (selector === '.media-group') return [group];
                if (selector === '.media-group video') return videos;
                if (selector === '.gallery-erome-video') return replacement ? [replacement] : [];
                return [];
            },
            createElement: () => ({}),
            documentElement: {classList: {add() {}}},
            addEventListener(type, listener) { listeners.set(type, listener); },
        },
        setInterval: () => 1,
        browser: {runtime: {sendNativeMessage(_channel, data) {
            reports.push(data);
            return Promise.resolve('{"resumeMedia":"clipA","resumeMs":20000,"expectedDurationMs":60000}');
        }}},
    });
    return {reports, replacement, dispatch(type, target) { listeners.get(type)?.({target}); }};
}

test('photo-only albums can open and unlisted albums stay covered', () => {
    assert.equal(open('index,follow', []).reports[0].focused, true);
    assert.equal(open('noindex,follow', []).reports[0].unavailable, true);
});

test('native controls use only MP4 sources published on the Erome CDN', () => {
    const cdn = 'https://v21.erome.com/fixture.mp4';
    const {replacement} = open('index,follow', [], cdn);
    assert.equal(replacement?.src, cdn);
    assert.equal(replacement.controls, true);
    assert.equal(replacement.id, 'fixtureClip');
    assert.equal(open('index,follow', [], 'https://v21.erome.com.invalid/fixture.mp4').replacement, undefined);
    assert.equal(open('noindex,follow', [], cdn).replacement, undefined);
});

test('continues only the stored clip and keeps the latest clip identity', async () => {
    const videos = [['clipA', 'https://v21.erome.com/a.mp4'], ['clipB', 'https://v21.erome.com/b.mp4']];
    const {reports, dispatch} = open('index,follow', videos);
    await Promise.resolve();
    dispatch('playing', videos[1]);
    assert.equal(videos[1].currentTime, 0.1);
    dispatch('playing', videos[0]);
    assert.equal(videos[0].currentTime, 20);
    videos[0].currentTime = 22.4;
    dispatch('timeupdate', videos[0]);
    assert.equal(reports.at(-1).media, 'clipA');
    assert.equal(reports.at(-1).positionMs, 22000);
});
