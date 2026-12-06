// QuickJS workload for profiling: mixed, deterministic.
function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
function sortTest() {
  let a = []; let s = 1;
  for (let i = 0; i < 60000; i++) { s = (s * 1103515245 + 12345) & 0x7fffffff; a.push(s); }
  a.sort((x, y) => x - y);
  return a[1000] + a[a.length - 1];
}
function objTest() {
  let o = {}, t = 0;
  for (let i = 0; i < 40000; i++) { o["k" + (i % 997)] = (o["k" + (i % 997)] | 0) + i; }
  for (const k in o) t += o[k];
  class P { constructor(x, y) { this.x = x; this.y = y; } len2() { return this.x * this.x + this.y * this.y; } }
  for (let i = 0; i < 100000; i++) t += new P(i & 15, i & 7).len2();
  return t;
}
function strTest() {
  let s = ""; for (let i = 0; i < 20000; i++) s += String.fromCharCode(97 + i % 26);
  let c = 0; for (let i = 0; i < 300; i++) c += s.replace(/[aeiou]/g, "_").split("_").length + s.indexOf("xyz");
  return c + JSON.stringify(JSON.parse(JSON.stringify({a: [1, 2, 3, {b: s.slice(0, 100)}]}))).length;
}
function mapTest() { const m = new Map(); let t = 0; for (let i = 0; i < 60000; i++) m.set(i * 7, i); for (let i = 0; i < 60000; i++) t += m.get(i * 7); return t; }
function fltTest() { let x = 0; for (let i = 1; i < 300000; i++) x += Math.sin(i) * Math.sqrt(i) / (i + 0.5); return Math.round(x * 1000); }
function bigTest() { let f = 1n; for (let i = 1n; i < 300n; i++) f *= i; return f.toString().length; }
console.log(fib(24), sortTest(), objTest(), strTest(), mapTest(), fltTest(), bigTest());
