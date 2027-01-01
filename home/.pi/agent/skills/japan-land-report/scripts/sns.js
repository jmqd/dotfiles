// SNS sweep for the land report (Japan): public X posts through Yahoo! JAPAN real-time search.
// Evaluate in a page at https://search.yahoo.co.jp/realtime/search?p=<anything> (same-origin API; no login).
// Rules: public posts only, aggregate counts and themes; handles are masked on the way in; never store, quote or link individual posts or people.
//   SNS.volume('北杜市')                 → {q, total, daily[], pos, neg}   (pos/neg = Yahoo's own classifier; null when too few posts)
//   await SNS.posts('長坂町', 200)       → [{t, text, likes}]  (≤ ~200 recent posts, 10 per page, handles → '@_', links removed)
//   SNS.themes(list)                     → {raw, unique, news_digests, classified, counts{}, untagged}
//   SNS.themes(list, SNS.MOVING)         → themes for posts about moving to the area
(() => {
const SNS = window.SNS = {
  version: '1.5.1',
  sleep: ms => new Promise(r => setTimeout(r, ms)),
  volume: async (q, days = 30) => {
    const j = await (await fetch(`/realtime/api/v1/transition?p=${encodeURIComponent(q)}&interval=86400&span=${days * 86400}&rkf=3&sentimentSince=&sentimentUntil=&samplingRate=`)).json();
    const e = j.tweetTransition?.entry || [], sp = j.sentimentPieChart || {};
    return {q, total: j.head?.totalResultsAvailable ?? e.reduce((s, x) => s + (x.count || 0), 0), daily: e.map(x => x.count),
            pos: sp.shouldRender ? sp.positive : null, neg: sp.shouldRender ? sp.negative : null, pos_raw: sp.positive ?? null, neg_raw: sp.negative ?? null};
  },
  volumes: async (qs, days = 30) => { const out = []; for (const q of qs) { out.push(await SNS.volume(q, days)); await SNS.sleep(400); } return out; },
  posts: async (q, max = 200) => {
    const seen = new Map();
    for (let s = 1; s <= max; s += 10) {
      const j = JSON.parse(await (await fetch(`/realtime/api/v1/pagination?p=${encodeURIComponent(q)}&rkf=3&start=${s}`)).text());
      const E = j.timeline?.entry || []; if (!E.length) break;
      for (const e of E) if (!seen.has(e.id)) seen.set(e.id, {t: e.createdAt, likes: e.likesCount || 0,
        text: (e.displayText || '').replace(/\tSTART\t|\tEND\t/g, '').replace(/https?:\/\/t\.co\/\S+/g, '').replace(/@\w+/g, '@_').replace(/\s+/g, ' ').trim()});
      await SNS.sleep(350);
    }
    return [...seen.values()];
  },
  dedupe: list => { const s = new Set(); return list.filter(p => { const k = p.text.replace(/\s/g, '').slice(0, 50); if (s.has(k)) return false; s.add(k); return true; }); },
  // Theme rules (Japanese keywords). Adjust per area; 市長(?!坂) avoids matching place names like 北杜市長坂町.
  RULES: {scenery: /富士山|八ヶ岳|甲斐駒|南アルプス|紅葉|星空|星が|景色|絶景|朝焼け|夕焼け|雲海|満月|高原|山並|稜線|冠雪|初雪/,
    food: /カフェ|ランチ|ラーメン|焼肉|蕎麦|そば処|パン|ワイン|ウイスキー|蒸溜所|珈琲|コーヒー|グルメ|レストラン|美味|食べ|スイーツ|喫茶/,
    events_tourism: /イベント|祭|マルシェ|フェア|キャンプ|ホテル|観光|スタンプ|ツアー|旅|温泉|牧場|美術館|ギャラリー|個展|演劇|ふるさと納税/,
    property_moving: /物件|売買|土地|別荘|空き家|移住|ログハウス|分譲|不動産|二拠点|賃貸/, wildlife: /熊|クマ|鹿|猿|イノシシ/,
    incidents: /事故|火災|火事|停電|逮捕|詐欺|容疑|死亡|重傷|衝突|行方不明|落石|運休|通行止め/, lost_pets: /迷子犬|迷い犬|迷子猫|保護犬/,
    politics: /自民|選挙|議員|市長(?!坂)|憲法|政治|首相|市議|知事/, energy: /水素|太陽光|メガソーラー|発電/, jobs: /募集|求人|採用/,
    farming: /農園|野菜|新米|かぼちゃ|カボチャ|収穫|畑|田んぼ|稲刈/, culture_history: /神社|寺|遺跡|妖怪|伝説|石仏|観音|城|湧水|史跡/},
  MOVING: {cold_winter: /寒|冬|雪|凍結|凍|薪|暖房|灯油/, cost: /費用|お金|高い|物価|ローン|価格|値段|円/, community: /地域|近所|自治会|区費|コミュニティ|人間関係|移住者|地元/,
    nature_joy: /自然|景色|最高|幸せ|癒|気持ちいい|空気|星|森/, regret: /後悔|失敗|撤退|戻る|やめ|厳し|大変/, bugs_wildlife: /虫|カメムシ|熊|クマ|鹿|サル|猿/,
    work: /仕事|リモート|テレワーク|二拠点|通勤/, house_land: /家|物件|土地|別荘|建て|ログ|リフォーム|中古/, car_access: /車|運転|スーパー|病院|買い物|不便/, humidity_mold: /湿気|カビ|結露/},
  themes: (list, rules = SNS.RULES, digest = /^🗻/) => {
    const L = SNS.dedupe(list), D = L.filter(p => digest && digest.test(p.text)), R = L.filter(p => !(digest && digest.test(p.text))), cnt = {}; let un = 0;
    for (const p of R) { let any = false; for (const [k, re] of Object.entries(rules)) if (re.test(p.text)) { cnt[k] = (cnt[k] || 0) + 1; any = true; } if (!any) un++; }
    const ts = L.map(p => p.t).sort();
    return {raw: list.length, unique: L.length, news_digests: D.length, classified: R.length, counts: cnt, untagged: un,
            range: ts.length ? [new Date(ts[0] * 1000).toISOString().slice(0, 10), new Date(ts[ts.length - 1] * 1000).toISOString().slice(0, 10)] : null};
  },
  // Short, paraphrase-ready snippets for the analyst to read (never paste them into the report verbatim).
  peek: (list, re, n = 12, len = 100) => SNS.dedupe(list).filter(p => re.test(p.text)).slice(0, n).map(p => p.text.slice(0, len)),
};
return 'SNS ' + SNS.version + ' ready';
})();
