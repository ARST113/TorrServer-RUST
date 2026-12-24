/*
 * Optional contract verification against an actual Lampa source checkout.
 * Run with LAMPA_TORSERVER_SOURCE=/path/to/lampa/src/interaction/torserver.js.
 * The upstream module is not vendored, and its real files/stream/toPlayUrl
 * functions execute unchanged. Only imports and the export binding are
 * substituted; Request supplies the HTTP fixture and records wire calls.
 */
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const crypto = require('node:crypto');
const path = require('node:path');
const source = process.env.LAMPA_TORSERVER_SOURCE;

test('actual stock Lampa Torserver module: settings/get, file listing, optional preload, Android/desktop/HTML play conversion', { skip: !source && 'set LAMPA_TORSERVER_SOURCE' }, async () => {
    const raw = fs.readFileSync(source, 'utf8');
    assert.match(raw, /function files\(hash, success, fail\)/);
    assert.match(raw, /function toPlayUrl\(url\)/);
    const stockSource = raw.replace(/^import .*$/gm,'').replace(/^export default\s*\{/m,'Lampa.Torserver = {');
    const hash = 'a'.repeat(40);
    const signed = 'play/'+hash+'/1?playback=2000000000.0.'+'c'.repeat(64);
    const base = 'https://example.test:19444';
    let preload = true, seen = [], set = {};
    let file;
    const Storage = {
        get: k => ({torrserver_url:base,torrserver_url_two:base}[k]),
        field: k => ({torrserver_use_link:'one',torrserver_preload:preload,torrserver_auth:true,torrserver_gts:false}[k]),
        set: (k,v) => {set[k]=v;}
    };
    class Request {
        clear() {}
        timeout() {}
        silent(url, success, fail, data) {
            seen.push({url, data: data ? JSON.parse(data):null});
            if(url.endsWith('/settings')) success({CacheSize: 1024});
            else if(url.endsWith('/torrents')) success({hash,file_stats:[{id:1,path:'file name.mkv',length:10,play_url:signed}]});
            else if(url.endsWith('/gst/echo')) fail();
            else assert.fail('Unexpected wire request '+url);
        }
    }
    const ctx = { URL, Map, Date:{now:()=>1_900_000_000_000}, Storage,
        Request, Utils:{checkEmptyUrl:url=>url}, Lampa:{ Storage, Listener:{follow(){}} } };
    vm.runInNewContext(stockSource,ctx);
    vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../lampa-simple-basic.js'),'utf8'),ctx);
    const tor=ctx.Lampa.Torserver;
    tor.connected(()=>{},()=>assert.fail('settings failed'));
    tor.files(hash,r=>{ file=r.file_stats[0]; },()=>assert.fail('list failed'));
    assert.equal(file.id,1);
    assert.equal(file.play_url,undefined);
    assert.equal(seen[0].url,base+'/settings');
    assert.deepEqual(seen[0].data,{action:'get'});
    assert.equal(seen[2].url,base+'/torrents');
    assert.deepEqual(seen[2].data,{action:'get',hash});
    const pre=tor.stream(file.path,hash,file.id);
    assert.equal(pre,base+'/stream/file%20name.mkv?link='+hash+'&index=1&preload');
    assert.equal(tor.toPlayUrl(pre),base+'/'+signed);
    preload=false;
    const play=tor.stream(file.path,hash,file.id);
    assert.equal(play,base+'/stream/file%20name.mkv?link='+hash+'&index=1&play');
    assert.equal(tor.toPlayUrl(play),base+'/'+signed);
    assert.equal(Object.keys(set).length,0);
    console.log('verified actual torserver.js SHA256 '+crypto.createHash('sha256').update(raw).digest('hex'));
});
