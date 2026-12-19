// The program that times the benchmark functions of one ES module inside the project's own test runner
// (nanolize.es_bench puts this text into the test file that vitest or Jest runs; benchmark_runner.py is the
// same program for a Python file, and what it says of the protocol holds here).
//
// A benchmark file exports functions named bench_<name> that take no argument, or one, the data, and only
// run a workload: they assert nothing, and what they return is ignored, except that a promise is awaited
// inside the timed part. Where the file also exports setup_<name>, that is called (and awaited) before every
// call of bench_<name>, outside the timed part, and what it gives is passed as the data.
//
// For every such function this program makes one call that is not timed (first_seconds), goes on calling it
// untimed until WARM_SECONDS have passed since that call began (the first call's time counts; a just-in-time
// compiler makes a function several times faster while it is called, and how many calls that takes depends
// on how long one takes, not on their number: measured; ``warm_seconds`` in the options is another length;
// a clock that stands still ends it after a number of calls),
// then makes ``calls`` timed calls and writes two
// times of each: the seconds that passed (performance.now() around the call alone) and the processor time
// the process used meanwhile (process.cpuUsage(), user and system, of all its threads: the garbage
// collector works on others, and what it does for a call that allocates is counted as the call's; a reader
// takes the clock that is steadier, performance.decided). ``calls`` is given by the verifier (the
// options' ``calls``, by function); for a function it names no number for, this program fixes one from
// further calls after the warm-up, by the rule of benchmark_runner.py (the shortest of up to three; so many
// that the timed calls take about ``sample_seconds`` together, at least MIN_CALLS, LONG_CALLS for a call
// longer than LONG seconds, at most MAX_CALLS). With ``only`` in the options, the functions it names are
// called, in its order, and no other. With ``max_call_seconds``, a function whose first two calls both take
// longer is not timed at all (too_slow).
//
// What the workload writes through the console or to the process's standard streams while it runs goes
// nowhere: the console's methods, the streams of a console of the test runner's own (which a method that the
// workload kept before, ``const log = console.log.bind(console)``, still writes to) and the process's two
// streams. Not reached: what is written to the descriptor itself (fs.writeSync(1, ...)). A function that
// throws is recorded with the name of what it threw and nothing else (error); the
// error itself is printed afterwards, and the test fails, so the runner ends with a status that is not zero.
//
// The report (performance.read takes it as it takes the Python runner's):
//   {"schema_version": 1, "loaded": true, "complete": true, "cases": [
//      {"name": "bench_x", "calls": n, "seconds": [...], "processor_seconds": [...], "first_seconds": s}
//    | {"name": "bench_x", "error": {"type": "TypeError", "importing": false}}
//    | {"name": "bench_x", "too_slow": s}]}
// and {"schema_version": 1, "loaded": false, "cases": [], "error": {...}} for a file that did not load. It is
// written after every function: a run that is stopped leaves what it reached. Beside these it says
// "slowdown": {file: factor} for the slowed files the process loaded (nanolize.es_slowdown's record; {} in a
// tree that is not marked), which nanolize.es_bench.slowdown reads.
//
// The report is written through Node's own module of files where the process hands it out
// (process.getBuiltinModule, Node 20.16 on: no test runner's mock of "fs" reaches it), else through the one
// this program is given, and after every write it is looked for: a report that is not there fails the test,
// so a run never ends well without one.
//
// The text keeps to syntax an old Node and every transform reads (no optional chaining, no import, no top
// level await), and asks for nothing but what it is given: ``load`` (a function that imports the benchmark
// file), ``files`` (Node's fs) and ``environment`` (the process's, with the two variables of the verifier).
// The clocks and the functions that write the report are taken once, before the benchmark file is loaded,
// and bound to their owners: code under test that replaces them later, or gives them a ``call`` of its own,
// changes nothing here. (It can still change what this program looks up when it uses it, JSON and Math
// among it: a run is evidence, as benchmark_runner.py says of itself.)
async function nanolizeBenchmark(load, files, environment) {
  var PREFIX = "bench_", SETUP = "setup_";
  var MIN_CALLS = 5;      // timed calls of a function in one run, at least: a median needs them
  var LONG = 0.5;         // seconds: a call that takes longer is a long one
  var LONG_CALLS = 3;     // timed calls of a long call in one run, at least
  var TRIES = 3;          // calls from which the number of calls is fixed; one for a long call
  var MAX_CALLS = 1000;   // and at most, however short one call is
  var WARM_SECONDS = 0.3; // untimed calls of a function go on until so long after its first call began
  var WARM_CALLS_A_SECOND = 2e7; // and no longer than so many calls for each second of it (no call is that short)
  var report = environment.NANOLIZE_BENCHMARK_REPORT;
  if (!report) {
    throw new Error("nanolize benchmark: no report is asked for (NANOLIZE_BENCHMARK_REPORT); this file is run by nanolize alone");
  }
  var options = JSON.parse(environment.NANOLIZE_BENCHMARK_OPTIONS || "{}");
  var given = options.calls || {};
  var written = { schema_version: 1, loaded: false, cases: [] };
  // The clocks, taken once and bound: a test that replaces them later (fake timers) replaces nothing here.
  var system = process, usage = system.cpuUsage.bind(system), high = system.hrtime.bind(system);
  var timer = typeof performance === "object" && performance && typeof performance.now === "function" ? performance : null;
  var read = timer ? timer.now.bind(timer) : null;
  var wall = read ? function () { return read() / 1000; }
                  : function () { var at = high(); return at[0] + at[1] / 1e9; };
  var cpu = function () { var used = usage(); return (used.user + used.system) / 1e6; };
  // Node's own module of files where the process hands it out: what a project's setup put in the place of
  // "fs" for its tests (a mock, a file system in memory) would write no report to the disk.
  try {
    if (typeof system.getBuiltinModule === "function") { files = system.getBuiltinModule("fs") || files; }
  } catch (error) { /* the one that was given */ }
  var writeFile = files.writeFileSync.bind(files), rename = files.renameSync.bind(files), exists = files.existsSync.bind(files);

  function marked() {
    // The slowed files of this process, each with its factor (nanolize.es_slowdown keeps them in the global scope).
    var found = {};
    try {
      var shared = (typeof globalThis === "object" ? globalThis : global).__nanolize_slowdown;
      var all = shared && typeof shared === "object" && shared.files || {};
      Object.keys(all).slice(0, 10000).forEach(function (path) {
        if (all[path] && typeof all[path].factor === "number") { found[path] = all[path].factor; }
      });
    } catch (error) { found = {}; }
    return found;
  }

  function write() {
    written.slowdown = marked();
    writeFile(report + ".tmp", JSON.stringify(written));
    rename(report + ".tmp", report);
    if (!exists(report)) {
      throw new Error("nanolize benchmark: the report is not on the disk after it was written (" + report + "): "
        + "the module of files this run was given is not Node's");
    }
  }

  function kind(error) {
    // What was thrown may be anything, an object whose properties throw when they are read too.
    try {
      var name = error !== null && typeof error === "object" || typeof error === "function"
        ? error.constructor && error.constructor.name || error.name : null;
      return String(name || typeof error).slice(0, 200);
    } catch (thrown) { return "object"; }
  }

  function importing(error) {
    // Whether something was being loaded when it failed: Node's and the runners' words for a module that is not there.
    try {
      var code = error !== null && typeof error === "object" ? String(error.code || "") : "";
      return code === "ERR_MODULE_NOT_FOUND" || code === "MODULE_NOT_FOUND" || code === "ERR_LOAD_URL";
    } catch (thrown) { return false; }
  }

  function quiet() {
    // While a function runs, what it prints is dropped; the answer is the function that puts everything back.
    var kept = [];
    function hush(owner, name) {
      try {
        var original = owner[name];
        if (typeof original !== "function") { return; }
        owner[name] = function () {
          var done = arguments[arguments.length - 1];
          if (typeof done === "function" && (name === "write")) { done(); }
          return true;
        };
        kept.push([owner, name, original]);
      } catch (error) { /* a stream or a console that takes no other function */ }
    }
    if (typeof console === "object" && console) {
      ["log", "info", "warn", "error", "debug", "trace", "dir", "table", "group", "groupCollapsed", "groupEnd"].forEach(
        function (name) { hush(console, name); });
      // A console of the test runner's own writes through streams of its own, and a method that the workload
      // kept before now (const log = console.log.bind(console)) still writes to them.
      ["_stdout", "_stderr"].forEach(function (name) {
        try {
          var stream = console[name];
          if (stream && typeof stream === "object" && stream !== system.stdout && stream !== system.stderr) { hush(stream, "write"); }
        } catch (error) { /* a console without them */ }
      });
    }
    if (system.stdout) { hush(system.stdout, "write"); }
    if (system.stderr) { hush(system.stderr, "write"); }
    return function () {
      while (kept.length) {
        var last = kept.pop();
        try { last[0][last[1]] = last[2]; } catch (error) { /* as above */ }
      }
    };
  }

  async function once(run, setup) {
    // One call: [the seconds that passed, the processor seconds the process used, the seconds setup took before it].
    var built = wall();
    var data = setup === null ? undefined : await setup();
    built = wall() - built;
    var used = cpu();
    var started = wall();
    var result = run(data);
    if (result !== null && typeof result === "object" && typeof result.then === "function") { await result; }
    var passed = wall() - started;
    return [passed, cpu() - used, built];
  }

  async function timed(run, setup, calls) {
    // The record of one benchmark function: its timed calls, or why it has none.
    var began = wall();
    var first = (await once(run, setup))[0];
    var limit = options.max_call_seconds;
    if (limit !== undefined && limit !== null && first > limit) {
      // A first call pays for what only a first call pays for: the limit is held against a second.
      var again = (await once(run, setup))[0];
      if (again > limit) { return { too_slow: again }; }
    }
    var warm = typeof options.warm_seconds === "number" ? options.warm_seconds : WARM_SECONDS;
    // Until the warm-up time is over, or after so many calls that a clock which stands still ends it too.
    for (var turns = warm * WARM_CALLS_A_SECOND + 1000; wall() - began < warm && turns > 0; turns -= 1) { await once(run, setup); }
    if (calls === undefined || calls === null) {
      // From calls after the warm-up. What setup_<name> takes before every call counts with the call.
      var single = Infinity, built = Infinity;
      for (var index = 0; index < (first < LONG ? TRIES : 1); index += 1) {
        var tried = await once(run, setup);
        single = Math.min(single, tried[0]);
        built = Math.min(built, tried[2]);
      }
      var sample = typeof options.sample_seconds === "number" ? options.sample_seconds : 0.2;
      var wanted = Math.ceil(sample / Math.max(single + built, 1e-9));
      calls = Math.max(single < LONG ? MIN_CALLS : LONG_CALLS, Math.min(MAX_CALLS, wanted));
    }
    var seconds = [], processor = [];
    for (var count = 0; count < calls; count += 1) {
      var time = await once(run, setup);
      seconds.push(time[0]);
      processor.push(time[1]);
    }
    return { calls: calls, seconds: seconds, processor_seconds: processor, first_seconds: first };
  }

  write();
  var found;
  try {
    found = await load();
    // A CommonJS file that an import loaded has its exports under ``default`` where their names were not read.
    found = Object.assign({}, found && typeof found.default === "object" && found.default ? found.default : {}, found);
  } catch (error) {
    written.error = { type: kind(error), importing: importing(error) };
    write();
    throw error;
  }
  var names = Object.keys(found).filter(function (name) {
    return name.slice(0, PREFIX.length) === PREFIX && typeof found[name] === "function";
  }).sort();
  if (options.only !== undefined && options.only !== null) {
    // The functions the verifier measures, in its order; the file may export more.
    names = options.only.filter(function (name, index) { return names.indexOf(name) !== -1 && options.only.indexOf(name) === index; });
  }
  written.loaded = true;
  var failed = [];
  for (var position = 0; position < names.length; position += 1) {
    var name = names[position];
    var setup = found[SETUP + name.slice(PREFIX.length)];
    var record = { name: name }, loud = quiet(), raised = null;
    try {
      Object.assign(record, await timed(found[name], typeof setup === "function" ? setup : null, given[name]));
    } catch (error) {
      raised = [error];
      record.error = { type: kind(error), importing: importing(error) };
    }
    loud();
    if (raised !== null) {
      failed.push(name);
      try { console.error(raised[0]); } catch (thrown) { /* an error that cannot be printed */ }
    }
    written.cases.push(record);
    write();  // after every function: a run that is stopped leaves what it reached
  }
  written.complete = true;
  write();
  if (failed.length) {
    throw new Error("nanolize benchmark: " + failed.join(", ") + " threw");
  }
}
