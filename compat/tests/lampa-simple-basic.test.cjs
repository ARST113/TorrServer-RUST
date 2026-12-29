const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const hash = 'a'.repeat(40);
const other = 'b'.repeat(40);
const future = 2_000_000_000;
const tag = 'c'.repeat(64);
const cap = id => 'play/' + hash + '/' + id + '?playback=' + future + '.' + (id-1) + '.' + tag;

function fixture(server = 'https://example.test:19444/torrserver') {
  let selected = server, auth = true, preload = true, answer, profile = 11, delayed = false, pending;
  const listeners = new Map();
  let filesCalls = 0, logs = [];
  const tor = {
    url() { return selected; },
    files(h, success) { filesCalls++; if(delayed) pending=()=>success(answer); else success(answer); return 'stock-return'; },
    stream(path, h, id) { return selected.replace(/\/$/,'') + '/stream/' + encodeURIComponent(path.split('/').pop()) + '?link=' + h + '&index=' + id + (preload ? '&preload' : '&play'); },
    toPlayUrl(url) { return url.replace('&preload','&play'); }
  };
  const ctx = { URL, Map, Date: { now: () => 1_900_000_000_000 }, console: { log: (...args) => logs.push(args) },
    Lampa: { Torserver: tor, Account: { Permit: { get profile(){ return { id: profile }; } }, listener: { follow(name, callback){ listeners.set(name, callback); } } },
    Storage: { field: name => name === 'torrserver_auth' ? auth : preload, set(){}, listener: { follow(name, callback){ listeners.set(name, callback); } } }, Listener: { follow() {} } } };
  const code = fs.readFileSync(require('node:path').join(__dirname, '../lampa-simple-basic.js'), 'utf8');
  const install = () => vm.runInNewContext(code, ctx);
  const load = (items, h=hash) => {
    answer = { hash: h, file_stats: items };
    let result;
    assert.equal(tor.files(h, got => { result = got; }, () => assert.fail('failure')), 'stock-return');
    return result;
  };
  return { tor, load, install, logs, calls: () => filesCalls, switchServer: s => selected=s, setAuth: a => auth=a, setPreload: p => preload=p,
    switchProfile: p => {profile=p; listeners.get('profile_select')?.();},
    silentSet: k => ctx.Lampa.Storage.set(k,'not-inspected',true),
    delay: () => {delayed=true;}, finish:()=>{delayed=false;pending();} };
}

test('ordinary Basic file listing dispatches exact signed file without preload; existing stock management callback unchanged', () => {
  const x = fixture(); x.install(); x.setPreload(false);
  const rows = x.load([{id: 1,path:'my file.mkv',play_url:cap(1),playback_url:'/native?secret=temporary'}, {id: 2,path:'next.mkv',play_url:cap(2)}]);
  assert.equal(rows.file_stats.length, 2);
  assert.equal(rows.file_stats[0].path, 'my file.mkv');
  assert.equal(rows.file_stats[0].play_url, undefined);
  assert.equal(rows.file_stats[0].playback_url, undefined);
  assert.equal(x.tor.toPlayUrl(x.tor.stream('my file.mkv',hash,1)), 'https://example.test:19444/torrserver/'+cap(1));
  assert.equal(x.tor.toPlayUrl(x.tor.stream('next.mkv',hash,2)), 'https://example.test:19444/torrserver/'+cap(2));
  assert.equal(x.calls(),1);
  assert.deepEqual(x.logs, []);
});

test('preload remains on stock URL and only playback conversion uses automatic file capability', () => {
  const x=fixture(); x.install(); x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  const input=x.tor.stream('f.mkv',hash,1);
  assert.match(input,/&preload$/);
  assert.equal(x.tor.toPlayUrl(input), 'https://example.test:19444/torrserver/'+cap(1));
  assert.match(x.tor.toPlayUrl(input.replace('&preload','&stat')), /&stat$/);
});

test('switches no foreign host, wrong port, wrong base path, unknown hash/file or malformed duplicate query', () => {
  const x=fixture(); x.install(); x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  const raw=x.tor.stream('f.mkv',hash,1).replace('&preload','&play');
  for(const u of [raw.replace('example.test','evil.test'),raw.replace(':19444',':443'),raw.replace('/torrserver/','/torrserver-evil/'), raw.replace(hash,other),raw.replace('index=1','index=2'),raw+'&index=1', raw+'&preload']) {
    assert.equal(x.tor.toPlayUrl(u), u.replace('&preload','&play'));
  }
  x.switchServer('https://example.test:19445/torrserver');
  assert.equal(x.tor.toPlayUrl(raw),raw);
  x.switchServer('https://example.test:19444/torrserver'); x.setAuth(false);
  assert.equal(x.tor.toPlayUrl(raw),raw);
});

test('rejects hostile returned URLs and expired tokens; plain TorrServer remains untouched, root external base supported', () => {
  const x=fixture('https://example.test:19444/'); x.install(); x.setPreload(false);
  for(const bad of ['https://evil.test/'+cap(1),'//evil.test/'+cap(1),'/'+cap(1),cap(1).replace(hash,other),cap(1).replace('/1?','/2?'),cap(1)+'&extra=1',cap(1).replace(future,'1')]) {
    x.load([{id:1,path:'f.mkv',play_url:bad}]);
    const raw=x.tor.stream('f.mkv',hash,1);
    assert.equal(x.tor.toPlayUrl(raw),raw);
  }
  x.load([{id:1,path:'f.mkv'}]);
  assert.equal(x.tor.toPlayUrl(x.tor.stream('f.mkv',hash,1)),x.tor.stream('f.mkv',hash,1));
  x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  assert.equal(x.tor.toPlayUrl(x.tor.stream('f.mkv',hash,1)),'https://example.test:19444/'+cap(1));
});

test('idempotent plugin and transparent non-seedpipe after switching different server',()=>{
  const x=fixture(); x.install(); const original=x.tor.files; x.install(); assert.equal(x.tor.files,original);
  x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  x.switchServer('https://other.example.test:19444');
  const plain=x.tor.stream('f.mkv',hash,1);
  assert.equal(x.tor.toPlayUrl(plain),plain.replace('&preload','&play'));
});

test('same endpoint profile switch and silent credential edit invalidate grants; stale async list cannot reintroduce them', () => {
  const x = fixture(); x.install(); x.setPreload(false);
  x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  const raw=x.tor.stream('f.mkv',hash,1);
  assert.notEqual(x.tor.toPlayUrl(raw),raw);
  x.switchProfile(12);
  assert.equal(x.tor.toPlayUrl(raw),raw);
  x.switchProfile(11);
  assert.equal(x.tor.toPlayUrl(raw),raw);
  x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  assert.notEqual(x.tor.toPlayUrl(raw),raw);
  x.silentSet('torrserver_password');
  assert.equal(x.tor.toPlayUrl(raw),raw);

  x.delay();
  x.load([{id:1,path:'f.mkv',play_url:cap(1)}]);
  x.switchProfile(99);
  x.finish();
  assert.equal(x.tor.toPlayUrl(raw),raw);
  x.switchProfile(11);
  assert.equal(x.tor.toPlayUrl(raw),raw);
});
