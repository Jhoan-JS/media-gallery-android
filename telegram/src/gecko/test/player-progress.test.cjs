const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');

const script = fs.readFileSync(path.join(__dirname, '../assets/player-resolution/resolution.js'), 'utf8');

function openPlayer(resumeMs) {
    const listeners = new Map();
    const reports = [];
    const video = {
        duration: 25, currentTime: 0, paused: false, ended: false, seeking: false,
        videoWidth: 1280, videoHeight: 720,
        seekable: {length: 1, start: () => 0, end: () => video.duration},
    };
    const placeholder = {...video, duration: NaN, videoWidth: 0, videoHeight: 0};
    const style = {setProperty() {}};
    const root = {
        querySelector: () => placeholder, querySelectorAll: () => [placeholder, video], style,
        getBoundingClientRect: () => ({width: 1000, height: 750, top: 0, left: 0}),
    };
    vm.runInNewContext(script, {
        location: {pathname: '/view_video.php', search: '?viewkey=fixture'}, URLSearchParams,
        document: {
            querySelector: () => root,
            querySelectorAll: () => [video],
            body: {style}, documentElement: {classList: {add() {}}},
            addEventListener(type, listen) { listeners.set(type, listen); },
        },
        innerWidth: 1000, innerHeight: 750, performance: {now: () => 0},
        setInterval: () => 1, clearInterval() {},
        browser: {runtime: {sendNativeMessage(_name, data) {
            reports.push(data);
            return Promise.resolve(JSON.stringify({expectedDurationMs: 600_000, resumeMs}));
        }}},
    });
    return {video, reports, dispatch: type => listeners.get(type)?.()};
}

test('seeks once in the matching video and ignores preroll timing', async () => {
    const {video, reports, dispatch} = openPlayer(38_000);
    await Promise.resolve();
    video.currentTime = 7;
    dispatch('timeupdate');
    assert.equal(video.currentTime, 7);
    assert.equal(reports.filter(row => row.positionMs !== undefined).length, 0);

    video.duration = 600.366;
    video.currentTime = 0.25;
    dispatch('playing');
    assert.equal(video.currentTime, 38);
    video.currentTime = 42.6;
    dispatch('timeupdate');
    assert.equal(reports.at(-1).positionMs, 42_000);
    video.currentTime = 17;
    dispatch('seeked');
    assert.equal(video.currentTime, 17);
    assert.equal(reports.at(-1).positionMs, 17_000);

    video.currentTime = video.duration;
    video.ended = true;
    dispatch('ended');
    assert.equal(reports.at(-1).positionMs, 600_366);
});

test('leaves untouched playback when seeking is not available', async () => {
    const {video, reports, dispatch} = openPlayer(38_000);
    await Promise.resolve();
    video.duration = 600;
    video.currentTime = 1;
    video.seekable.length = 0;
    dispatch('playing');
    assert.equal(video.currentTime, 1);
    video.currentTime = 7.2;
    dispatch('timeupdate');
    assert.equal(reports.at(-1).positionMs, 7000);
});
