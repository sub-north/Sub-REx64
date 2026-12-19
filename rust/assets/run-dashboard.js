// Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/* Live view of one nanolize run. The run's flow (where it is, the path it took, who is working)
   is drawn by run-flow.js from view.flow; this script owns the page (polling, the header, the
   events) and each stage's detail panel. Pure model functions are exported for tests; the browser
   part builds DOM nodes with textContent only (agent and job text is data). */
(function (root, factory) {
  "use strict";
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else {
    root.NanolizeRunDashboard = api;
    if (root.document) root.NanolizeRunPage = api.start(root);  // the running page: stop() and refresh()
  }
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  // Stage ids, titles and roles come from the server (run_dashboard.STAGES, in view.model.stages).
  const ROLES = {verifier: "Understanding / verifier", implementer: "Implementer"};
  const REVIEW_DOWN = new Set(["stopped", "failed", "unavailable"]);  // a selection service that no longer serves
  const LABEL = {done: "Done", active: "Running", pending: "Waiting", skipped: "Skipped", failed: "Failed",
    gap: "With gaps", notrun: "Not run", looped: "Re-runs next", stopped: "Cancelled", paused: "Paused", unknown: "Not reported"};
  const REACHED = new Set(["done", "active", "failed", "gap", "looped", "stopped", "paused"]);
  const JOB_STATUS = {queued: "Queued", running: "Running", cancelling: "Cancelling", cancel_requested: "Cancelling",
    cleanup_pending: "Cleanup pending", succeeded: "Succeeded", completed_with_gaps: "Completed with gaps",
    delivered_with_failures: "Delivered with failures",
    failed: "Failed", cancelled: "Cancelled", paused: "Paused",
    // A draft job's final status (the draft job of a pair wrote the first implementation of every scope and
    // stopped): it ended, and neither failed nor delivered. The run page's own job is never a draft job.
    draft_ready: "Draft ready"};
  // Statuses under which no worker runs the job (execution.TERMINAL); the graph panel shares them.
  const TERMINAL = new Set(["succeeded", "completed_with_gaps", "delivered_with_failures", "failed", "cancelled", "paused", "draft_ready"]);
  const ROUND_HEADERS = ["Round", "Mode", "Author", "Retained checks", "Install", "Decision"];
  const MODES = {initial: "Initial rewrite", behavior_repair: "Behavior repair", delivery_repair: "Delivery repair",
    performance_repair: "Performance repair", task_optimization: "Optimization", restore: "Restore saved candidate",
    restore_best: "Restore the best candidate", review: "Review", merge: "Merge saved candidates"};
  const DECISIONS = {restore: "Restore the saved candidate", restore_best: "Restore the candidate with the fewest failures",
    behavior_repair: "Repair failed behavior",
    delivery_repair: "Repair delivery checks", performance_repair: "Repair performance",
    // The repair policy asks for no optimization. A decision that has an author call made again after its
    // output was refused names that call's phase, which can be a controller's optimizing call.
    task_optimization: "Optimize the candidate", null: "Finish this job"};
  // Why repair stopped (result.stop_reason) and the best candidate was delivered.
  const STOP_RULES = {
    repair_stalled: "Repair stopped after {n} rounds without progress; the candidate with the fewest failures was delivered",
    attempt_limit_reached: "Repair stopped at the author-attempt limit; the candidate with the fewest failures was delivered",
    repair_limit_reached: "Repair stopped at the owner's limit on behavior repairs; the candidate with the fewest failures was delivered",
    time_exhausted: "Repair stopped with too little time left for another author call; the candidate with the fewest failures was delivered",
    token_limit_reached: "Repair stopped at the owner's token limit; the candidate with the fewest failures was delivered",
    inconclusive_checks: "Repair stopped with checks the candidate left inconclusive; the candidate with the fewest failures was delivered",
    controller_stopped: "Repair stopped on the controller's advice; the candidate with the fewest failures was delivered"};
  const REASONS = {no_executed_failures: "no executed failures", retrying_failed_checks: "failed checks",
    retrying_delivery_checks: "delivery checks failed",
    // The author call is made again in the mode it had (DECISIONS: the decision names that mode).
    retrying_rejected_output: "the author's output was refused",
    restoring_accepted_candidate: "optimization did not help",
    frozen_evidence_changed: "frozen evidence changed", attempt_limit_reached: "attempt limit reached",
    repair_limit_reached: "behavior repair limit reached",
    frozen_inputs_changed: "checks changed frozen inputs; the accepted candidate was restored",
    repair_stalled: "no progress for 3 rounds", nonbehavior_delivery_failure: "delivery failure",
    time_exhausted: "too little time left", token_limit_reached: "token limit reached", inconclusive_checks: "checks left inconclusive",
    controller_stopped: "controller advised stopping", controller_repair: "controller-focused repair",
    controller_restore_accepted: "controller restored the accepted candidate",
    controller_restore_best: "controller restored the best candidate",
    // why a call of design_leaf_tests did not run (its result's reason)
    no_target: "no leaf left to design for", design_off: "the leaf test policy turns design off",
    no_knowledge: "the manifest has no behavior knowledge", no_test_template: "no check shows how to run one test file",
    no_runner: "no runner for the test agents", design_stopped: "the design stopped (its event says why)",
    test_runner_not_installed: "the test runner of the design's command is not installed",
    designed_form_not_available: "no test file is designed for the project's test runner yet",
    unsafe_baseline: "the original baseline is unsafe",
    // why no designer was asked for the leaves of a compiled language (a runner failure's status in designed-tests.json:
    // leaf_test_design), and the readiness audit's notes of a selection that holds such leaves and has no build shell,
    // or a build shell that builds none of a leaf's own source files by itself
    toolchain_not_available: "the programs that build the language are not there where the checks run",
    build_failed_on_original: "the project does not build with its build shell where the checks run",
    shell_fails_in_edition: "a file builds against the original and not in a tree that holds what a candidate holds",
    build_shell_missing: "no build shell for a compiled language of the selection",
    knockout_units_missing: "no knockout reaches the source of a compiled capability of the selection",
    // a job with performance acceptance on: why its decision repairs performance or stops repairing it,
    // and why a comparison with the original measured nothing (performance_evidence)
    retrying_performance: "slower than the original allows", performance_repair_limit_reached: "performance repair limit reached",
    behavior_acceptance_pending: "behavior not accepted yet", no_contract: "no frozen performance benchmarks",
    design_not_run: "the design of the benchmarks did not run to its end",
    contract_not_readable: "performance contract not readable", size_not_measured: "size not measured",
    contract_files_changed: "benchmark files changed after the freeze", not_measured: "no comparison on this candidate"};
  // Why a performance claim of the project is not measured, or is measured and decides nothing: every code a
  // performance contract may give (performance.NOT_MEASURED; tests/test_run_dashboard.py holds the two together).
  // The language a benchmark file is written in, where it is another than Python (a name of the verifier's table
  // of languages: performance_evidence shows no other), as a reader says it.
  const BENCHMARK_LANGUAGES = {python: "Python", node: "JavaScript or TypeScript", cpp: "C or C++", rust: "Rust", go: "Go"};
  const CLAIM_REASONS = {
    capability_not_selected: "its capability is not a selected leaf of this job",
    internal_capability: "its capability is internal and reached only through others",
    exempted: "the owner exempted its capability from tests",
    no_exclusive_python_source: "its capability has no Python source file of its own",
    kept_as_original: "the job keeps the code of its capability as the original has it",
    capability_groups_others: "its capability only groups others and names no leaf that does the work",
    capability_questioned: "the capability it names is not the one its own source reaches",
    language_without_designed_benchmark: "no benchmark is designed for the language of its capability",
    no_exclusive_source: "its capability has no source file of its own",
    no_build_shell: "the manifest names no build shell for the language of its capability",
    no_own_compile_unit: "its capability owns nothing that is compiled alone",
    slowed_build_failed: "the project does not build with the source of its capability slowed",
    no_node_test_runner: "the job has no vitest or Jest command to run a benchmark of its capability",
    build_failed_on_original: "the original could not be built to measure it",
    over_limit: "its benchmark passed a limit of processes or of memory on the original",
    no_gpu_available: "it runs on a GPU and none could be had",
    designer_declined: "the designer wrote no benchmark for it",
    no_accepted_file: "no benchmark file of it was accepted",
    beyond_max_benchmarks: "the job already had as many benchmarks as its owner allows",
    design_not_run: "the design of its benchmark did not run to its end",
    trial_unavailable: "its benchmark could not be timed on the original",
    fails_on_original: "its benchmark raises an error on the original",
    too_slow: "its benchmark takes too long on the original",
    not_reported: "the benchmark runner did not run its benchmark",
    no_function_bodies: "its capability has no function that can be made slower",
    fails_when_slowed: "its benchmark raises an error once its capability is made slower",
    slowed_run_stopped: "its benchmark did not end in time once its capability was made slower",
    original_failed: "its benchmark failed on the original in one of the runs",
    checks_modified_inputs: "its benchmark changed files of the project that other runs read",
    runtime_audit: "its benchmark did not import the project from the tree under test",
    budget_exhausted: "the time for the design ran out before it was measured",
    export_unavailable: "the original could not be exported to measure it",
    symlink_escapes_export: "the original holds a link that leads out of its tree",
    frozen_tree_mismatch: "the original could not be exported as it was frozen",
    symlinked_source: "a source file of its capability is a link",
    slowdown_not_detected: "its benchmark did not get slower when its capability was made slower",
    leaf_not_entered: "its benchmark made no call into the source files of its capability",
    too_noisy: "two runs of the original differed too much on its benchmark",
    command_not_measured: "the command claim it names was not measured on the original",
    command_without_criterion: "no number of the command claim it names is a criterion"};
  // Why a command claim (the project's own benchmark command, performance_commands) is not measured or a number
  // of it is no criterion (performance_commands.REASONS; tests/test_run_dashboard.py holds the two together), and
  // after them what a comparison may say of a number beside its outcome.
  const COMMAND_REASONS = {
    not_stable: "its repeats on the original differ by more than is allowed for a criterion",
    number_not_found: "the command's output does not hold the number",
    output_truncated: "the command printed more than is read, so no number is taken from its output",
    not_positive: "the figure is not a positive number",
    fails_on_original: "the command fails on the original",
    too_slow: "one run of the command exceeds its time limit on the original",
    not_started: "the command could not be started",
    script_missing: "a file of the benchmark is not in the original",
    no_gpu_available: "the command runs on GPUs and none could be had",
    trial_unavailable: "the command could not be run on the original",
    budget_exhausted: "the time ran out before the command was measured",
    export_unavailable: "a tree could not be exported to run the command",
    symlink_escapes_export: "the tree holds a link that leads out of it",
    frozen_tree_mismatch: "the original could not be exported as it was frozen",
    freeze_not_run: "the command was never run on the original",
    build_failed_on_original: "the command's program does not build on the original",
    build_not_configured: "the command is built by the job's preparation recipes, and the job has none",
    over_limit: "a run of the command was ended for a limit of processes, of memory or of time"};
  const COMMAND_OUTCOMES = {
    command_failed: "the command failed on the candidate",
    build_failed: "the command's program did not build on the candidate",
    original_build_failed: "the command's program did not build on the original in this comparison",
    original_failed: "the command failed on the original in this comparison",
    too_noisy: "the original's repeats differed by more than allowed in this comparison",
    behavior_acceptance_pending: "behavior not accepted yet",
    not_measured: "not measured"};
  // The gaps of a delivery acceptance report (job_tools.acceptance.GAPS), as the page names them.
  const GAPS = {current_full_behavior_comparison_missing_or_failed: "No passing full comparison of the current code",
    original_retained_checks_not_passed: "Retained checks without a passing verdict",
    owner_delivery_checks_not_passed: "Owner delivery checks not passed", installation_not_passed: "Installation not passed",
    unstable_observations: "Unstable observations", candidate_preparation_not_passed: "Candidate preparation not passed",
    // A kept file imports, from code an author rewrote, a name that is no longer there (job_tools.joins): the one gap kept code can be.
    carried_joins_broken: "Names that kept files import are missing",
    original_coverage_incomplete: "Original coverage or baseline incomplete",
    behavior_obligations_incomplete: "Behavior obligations incomplete", original_checks_not_verified: "Left-out original tests not verified",
    performance_not_preserved: "Performance not preserved", performance_not_measured: "Performance not measured",
    code_size_not_measured: "Code size not measured", unresolved_unknowns: "Blocked questions not settled",
    candidate_not_selected: "Candidate not selected"};
  // The kinds of evidence a delivery reads (job_tools.acceptance.EVIDENCE), as the page names them.
  const EVIDENCE_KINDS = {verification: "the comparison", checks: "the owner's delivery checks", installation: "the installation",
    performance: "the performance comparison"};
  // The form of a code in the job's records (a reason a claim is not measured for, a gap's name): small letters,
  // digits and underscores, a letter first, 64 characters at most. What has another form is never printed as one.
  const CODE = /^[a-z][a-z0-9_]{0,63}$/;
  // What deliver(require) asks of the delivery's status (job_tools.deliver.REQUIRE).
  const REQUIRE = {any: "any delivery", no_failures: "no observed failure", best_reachable: "no gap a tool can still close",
    succeeded: "a succeeded delivery"};
  // Canonical discovery steps; the host agent reports their status by id.
  const DISCOVER_STEPS = [
    {id: "env", kind: "step", label: "Test environment", rule: "Requirements read statically; new venv outside the repository, without the target project"},
    {id: "evidence", kind: "step", label: "Static evidence", rule: "Inventory, symbols, imports and entrypoints; target code is never imported or run"},
    {id: "graph", kind: "step", label: "Structure index", optional: true, rule: "Built by nanolize on a copy of the commit; judged current by file content, never by commit id"},
    {id: "manifest", kind: "gate", label: "Capability map", rule: "Every production source file mapped; required core and true dependencies declared"},
    {id: "knowledge", kind: "step", label: "Behavior knowledge", rule: "What the capability graph states; unknown behavior stays explicit"},
    {id: "bind", kind: "step", label: "Bind to the index", optional: true, rule: "On the final manifest, before the plan: references between capabilities, counted by kind; a refused bind leaves the run unbound and says so"},
    {id: "plan", kind: "step", label: "Scope plan", rule: "Core preset plus dependency closure; source + configuration token inventory"},
    {id: "audit", kind: "gate", label: "Readiness audit", rule: "Each selected source leaf has a direct check, at least one output comparison, mixed checks adapted"},
    {id: "doctor", kind: "step", label: "Prerequisites", rule: "Runner and execution backend available"},
  ];

  /* Page language. English text is the key; a missing translation falls back to English.
     {name} slots are filled once, so inserted agent or job text is never re-expanded. */
  const LOCALES = ["en", "zh-CN"];
  const ZH = {
    "Where the run is now": "运行现在在哪里", "Run flow": "运行流程", "Flow": "流程",
    "Each row is one lap: the run starts a new one whenever it goes back to an earlier stage.": "每一行是一圈：每当运行回到更早的阶段，就另起一行。",
    "Rn: the calls the controller chose in round n": "Rn：controller 在第 n 轮选择的调用", "Planned, not run yet": "计划中，尚未运行",
    "The flow shows what was done, in the order it was done: the host agent's steps as it reported them, the job's from its own records. Passing checks are bounded evidence, not proof of full equivalence.":
      "流程图按发生的先后显示做过的事：host agent 的步骤按它自己的汇报，job 的步骤取自 job 自己的记录。检查通过只是有限的证据，不能证明完全等价。",
    // stages, roles and states
    "Discover": "发现", "Select scope": "选择范围", "Freeze contract": "冻结契约",
    "Rewrite": "重写", "Verify & repair": "验证与修复", "Deliver": "交付",
    "Understanding / verifier": "理解 / 验证方", "Implementer": "实现者",
    "Done": "完成", "Running": "进行中", "Waiting": "等待", "Skipped": "已跳过", "Failed": "失败",
    "With gaps": "有缺口", "Not run": "未运行", "Re-runs next": "将重新运行", "Cancelled": "已取消", "Not reported": "未上报",
    "Paused": "已暂停", "Draft ready": "草稿完成",
    "Paused for the owner between two steps. Resume the job to continue.": "任务在两个步骤之间为 owner 暂停。续跑后继续。",
    "Paused: the controller waits for the owner's answer to {ids}. Answer below (or with nanolize job-answer), then resume the job.":
      "已暂停：controller 在等 owner 回答 {ids}。在下面回答（或用 nanolize job-answer），然后续跑。",
    "Paused: the controller waits for the owner's answer to {ids} (nanolize job-answer). Resume the job after answering.":
      "已暂停：controller 在等 owner 回答 {ids}（nanolize job-answer）。回答后再续跑。",
    "Paused: the controller waits for the owner to authorize {ids} (nanolize job-authorize). Resume the job after authorizing.":
      "已暂停：controller 在等 owner 授权 {ids}（nanolize job-authorize）。授权后再续跑。",
    "Paused: the job's run time is spent and no accepted candidate can be delivered. Add run time to continue (nanolize job-resume --add-seconds N); the job's last event says what else it can do.":
      "已暂停：作业的运行时间已用完，且没有可交付的已验收候选版本。追加时间后可继续（nanolize job-resume --add-seconds N）；还能怎么做，见作业的最后一条事件。",
    "Paused: the owner's token limit is spent and no accepted candidate can be delivered. Add tokens to continue (nanolize job-resume --add-tokens N); the job's last event says what else it can do.":
      "已暂停：owner 的 token 上限已用完，且没有可交付的已验收候选版本。追加 token 后可继续（nanolize job-resume --add-tokens N）；还能怎么做，见作业的最后一条事件。",
    "Paused: this job's checks cannot be run where they are to run (a compute node that cannot be used, or a machine without the GPUs they ask for). The job's last event says what its owner can do.":
      "已暂停：这个作业的检查现在无法在它该跑的地方运行（计算节点用不了，或者机器上没有它要的 GPU）。owner 能怎么做，见作业的最后一条事件。",
    "Paused: some of this job's checks need a GPU and none can be used here. Exclude them (nanolize job-resume --exclude-unrunnable) or resume where a GPU is available.":
      "已暂停：这个作业有些检查需要 GPU，而这里没有可用的 GPU。排除它们（nanolize job-resume --exclude-unrunnable），或在有 GPU 的地方续跑。",
    "Paused: what the original's checks read changed while the job's first baseline was captured, and nothing of that capture was kept. Resume the job once the cause is gone: its baseline is captured again. The job's last event says what changed.":
      "已暂停：采集原版的第一条基线时，检查读到的输入或环境发生了变化，这次采集的结果没有保留。原因消除后续跑即可，基线会重新采集；具体是什么变了，见作业的最后一条事件。",
    "Paused: a runner of this job did not pass the trial that a launch begins with, before anything else was run in that launch. Repair the runner or its settings, then resume the job: the trial is made again. The job's last event says which runner failed and how. If its only fault is that it reports no usage, a job started without the trial runs it as before, with its usage uncounted (nanolize review --no-runner-trial, or runner_trial=false).":
      "已暂停：这个作业有 runner 没有通过一次启动开头的试调，这次启动里还没有运行别的任何东西。修好 runner 或它的设置后续跑，会重新试调；是哪个 runner、怎么失败的，见作业的最后一条事件。如果它只是没有上报用量，可以取消这个作业、另起一个不做试调的作业照旧运行，用量不计（nanolize review --no-runner-trial，或 runner_trial=false）。",
    "Paused at a stop that only the job's controller may override (an original baseline that is no usable behavior oracle, or a comparison that saw frozen inputs change). Either its agent did not answer, or the stop came where no controller round is held: before the job's first full comparison, or in a draft job. Resume the job once the cause is gone: the agent is asked again, or the step is taken again. What the job has made so far is kept; its last event says which of the two it was.":
      "已暂停：作业停在一个只有它的 controller 才能推翻的停止点（原版基线不能作为行为基准，或者有一次比对看到冻结输入变了）。要么是 controller 的 agent 没有作答，要么是这个停止点出现在不开 controller 回合的地方：作业第一次完整对比之前，或者草稿作业里。原因消除后续跑：会再次询问 agent，或者重做这一步。作业已经做出的东西都保留着；是哪一种情况，见作业的最后一条事件。",
    "Paused: the job waits for its owner.": "已暂停：任务在等 owner。",
    "Queued": "排队中", "Cancelling": "正在取消", "Cleanup pending": "待清理", "Succeeded": "成功",
    "Completed with gaps": "完成但有缺口", "Needs attention": "需要处理", "Waiting for Submit": "等待 Submit", "Submitting the scope": "正在提交范围",
    "Discovering": "发现中", "Preparing": "准备中",
    // author-call modes, decisions and reasons
    "Initial rewrite": "初次重写", "Behavior repair": "行为修复", "Delivery repair": "交付修复",
    "Optimization": "优化", "Restore saved candidate": "恢复已保存的候选版本",
    "Restore the saved candidate": "恢复已保存的候选版本", "Repair failed behavior": "修复失败的行为",
    "Repair delivery checks": "修复交付检查",
    "Optimize the candidate": "优化候选版本", "Finish this job": "结束此 job",
    "Performance repair": "性能修复", "Repair performance": "修复性能",
    "slower than the original allows": "比原版慢，超出允许的幅度", "performance repair limit reached": "已达到性能修复上限",
    "the last change broke what had passed": "上一次改动弄坏了原先已通过的内容",
    "behavior not accepted yet": "行为尚未通过验收", "no frozen performance benchmarks": "没有冻结的性能基准",
    "the design of the benchmarks did not run to its end": "性能基准的设计没有运行到结束",
    "performance contract not readable": "性能契约无法读取", "size not measured": "体积未能测量",
    "benchmark files changed after the freeze": "冻结之后基准文件被改动", "no comparison on this candidate": "这个候选版本没有做过比较",
    "no executed failures": "没有已执行的失败", "failed checks": "检查失败", "delivery checks failed": "交付检查失败",
    "optimization did not help": "优化没有改善", "the author's output was refused": "作者的输出被拒绝",
    "frozen evidence changed": "冻结证据被改动", "attempt limit reached": "已达到尝试上限",
    "behavior repair limit reached": "已达到行为修复次数上限",
    "checks changed frozen inputs; the accepted candidate was restored": "检查改动了冻结的输入，已恢复通过验收的候选版本",
    "delivery failure": "交付失败",
    "no leaf left to design for": "没有还需要设计测试的叶节点", "the leaf test policy turns design off": "叶节点测试策略关闭了测试设计",
    "the manifest has no behavior knowledge": "manifest 没有行为知识", "no check shows how to run one test file": "没有检查能说明怎样运行单个测试文件",
    "the test runner of the design's command is not installed": "设计命令所用的测试运行器未安装",
    "no test file is designed for the project's test runner yet": "尚不能为该项目的测试运行器设计测试文件",
    "no runner for the test agents": "测试 agent 没有可用的 runner", "the design stopped (its event says why)": "设计中途停止（原因见它的事件）",
    "the original baseline is unsafe": "原版基线不安全",
    "the programs that build the language are not there where the checks run": "检查运行的地方没有构建这门语言的程序",
    "the project does not build with its build shell where the checks run": "项目在检查运行的地方用它的构建外壳构建不出来",
    "a file builds against the original and not in a tree that holds what a candidate holds": "文件对着原版构建得出来，在只含候选版本所含文件的树里构建不出来",
    "no build shell for a compiled language of the selection": "所选范围里有编译型语言没有构建外壳",
    "no knockout reaches the source of a compiled capability of the selection": "所选范围里有编译型能力的源码没有任何敲除能够触及",
    // stage 01
    "Test environment": "测试环境", "Requirements read statically; new venv outside the repository, without the target project": "静态读取依赖；在仓库外新建 venv，不安装目标项目本身",
    "Static evidence": "静态证据", "Inventory, symbols, imports and entrypoints; target code is never imported or run": "文件清单、符号、导入和入口；从不导入或运行目标代码",
    "Structure index": "结构索引", "Built by nanolize on a copy of the commit; judged current by file content, never by commit id": "由 nanolize 在该提交的副本上构建；是否过期按文件内容判断，不看提交号",
    "Capability map": "能力图", "Every production source file mapped; required core and true dependencies declared": "每个生产源文件都已映射；声明了必需核心和真实依赖",
    "Behavior knowledge": "行为知识", 
    "Bind to the index": "绑定到索引", "On the final manifest, before the plan: references between capabilities, counted by kind; a refused bind leaves the run unbound and says so": "在最终的清单上、规划之前：把能力之间的引用按类型计数；绑定被拒时运行照常继续、不带索引，并明确说明",
    "Scope plan": "范围规划", "Core preset plus dependency closure; source + configuration token inventory": "核心预设加依赖闭包；统计源码 + 配置 token",
    "Readiness audit": "就绪审计", "Each selected source leaf has a direct check, at least one output comparison, mixed checks adapted": "每个选中的源码叶节点都有直接检查，至少一项输出比对，混合检查已适配",
    "Prerequisites": "前置条件", "Runner and execution backend available": "runner 和执行后端可用",
    "The host agent is mapping the repository.": "宿主 agent 正在梳理仓库。", "Waiting for the host agent.": "等待宿主 agent。",
    "optional": "可选", "reported by the agent": "由 agent 上报",
    // stage 02
    "Selection submitted; the job owns the rest of the run.": "已提交选择；后续阶段由 job 负责。",
    "Choose capabilities below, then press Submit & start.": "请在下方选择能力，然后点击 Submit & start。",
    "The selection page starts after discovery.": "发现阶段结束后启动选择页面。",
    "Selection service": "选择服务", "public link": "公开链接", "local": "本机", "serving": "服务中",
    "Owner-configured runner, checks and limits; this page can only send a scope selection": "runner、检查和限额由所有者配置；此页面只能提交范围选择",
    "Choose capabilities": "选择能力", "{kept} of {total} kept": "保留 {kept}/{total}", "submitted": "已提交", "in the panel below": "在下方面板中",
    "Submit checks": "提交检查", "Schema-3 selection; manifest and operation contract must match; readiness re-audited for this scope; each submission creates at most one job and retrying the same submission reuses it": "schema-3 选择；manifest 和操作契约必须一致；按此范围重新审计就绪性；每次提交最多创建一个 job，重试同一次提交会复用它",
    "The selection service is {status}; restart the review to choose a scope.": "选择服务{status}；请重启审阅后再选择范围。", "+{n} more": "另外 {n} 项",
    "Job queued": "Job 已排队", "Size target": "规模目标", "{percent}% · advisory": "{percent}% · 仅供参考",
    // the scope check in stage 02, and the scope drift of a delivery
    "Scope check": "范围核对", "could not be made": "未能完成",
    "; the check reads imports and references only, so a selection that passes it can still fail when the job freezes its contract": "；核对只读导入和引用，所以通过核对的选择在作业冻结契约时仍可能失败",
    "What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; a review that blocks holds a submission back until a written reason is given": "保留的部分还依赖被排除部分的哪些东西，依据导入表和结构索引；开启拦截的审阅在给出书面理由之前不让提交",
    "What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; this review holds a submission back for it until a written reason is given": "保留的部分还依赖被排除部分的哪些东西，依据导入表和结构索引；本次审阅开启了拦截，给出书面理由之前不让提交",
    "What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; this review only reports it and refuses no submission": "保留的部分还依赖被排除部分的哪些东西，依据导入表和结构索引；本次审阅只报告，不拒绝任何提交",
    "uses of left-out files by kept files: {n}": "保留的文件用到被排除的文件：{n} 对", "manifest not bound to the index": "manifest 没有绑定到索引",
    "nothing holds against this selection": "核对没有发现会拦下提交的问题", "opening selection: {found}": "打开时的选择：{found}",
    "Pairs of a kept file and a left-out file it uses: {n}, in {places} places": "保留的文件用到被排除的文件：{n} 对，共 {places} 处",
    "Pairs besides these whose every use goes through an import the kept code is written to do without (under TYPE_CHECKING, or in a try that catches the failed import), for which no submission is held back: {n}":
      "除此之外，每处使用都经过一条保留的代码本来就能不靠它运行的导入（写在 TYPE_CHECKING 下，或写在会捕获导入失败的 try 里）、因而不会拦下提交的：{n} 对",
    "Whole-module imports of left-out modules in an __init__.py: {n}": "__init__.py 里整体导入被排除的模块：{n} 条",
    "Imports that run code when imported: {n}, {calls} calls": "导入时会执行代码的导入：{n} 条，共 {calls} 次调用",
    "Undeclared dependencies among kept capabilities: {n}": "保留的能力之间未声明的依赖：{n} 对",
    "Symbols outside the declared interface: {n}": "不在声明接口里的符号：{n} 个",
    "Files no route brings into a candidate: {n}, {named} named by kept code or tests": "没有途径进入候选版本的文件：{n} 个，其中 {named} 个被保留的代码或测试按名字引用",
    "The manifest could be bound to the structure index and is not": "manifest 可以绑定到结构索引，但还没有绑定",
    "Made without a structure index: {n} classes not checked": "没有结构索引：有 {n} 类没有核对",
    "Reported only: the job started as selected": "只报告：作业按所选范围启动",
    "Started with a written reason, which is kept with the job": "带书面理由启动，理由保存在作业里",
    "Scope drift": "范围漂移", "files of left-out capabilities in the delivered code again: {n}": "交付的代码里又出现只属于被排除能力的文件：{n} 个",
    "Files that only left-out capabilities own, found again at the same path in the delivered commit; their names are in the job's scope-drift.json": "只属于被排除能力的文件，在交付的提交里同一路径上又出现；文件名在作业的 scope-drift.json 里",
    // the scope baseline: the pause of a job whose run found too much, its item in stage 03, and what a delivery set aside
    "Paused in its freeze: one run of the scope baseline found more than a job goes on with by itself. Each finding is a check of a kept capability that the run newly shows failing on the original once what the selection removes is taken out, twice and the same way, and passing on the original unchanged; such a check is a finding also where the baseline's tree attributes no check. The job has called no author since. Either cancel it and start a job with a corrected selection (keep the capability, declare the dependency, move the file to a kept capability or carry it), or resume it: it goes on with what it found. A check that a candidate then fails only as the scope baseline shows it failing is never sent to an author, and a delivery carries it as a gap; where a kept file cannot be imported in the baseline's tree, no check is attributed to the scope and each stays its author's to make pass. The job's events say how many findings and for which capabilities; its scope-baseline.json names the checks with what each misses, the places in kept code that use a removed name, and the kept files that cannot be imported.":
      "已在冻结阶段暂停：范围基线的一次运行发现的问题，超过了作业自己继续往下跑的上限。每一项问题是保留能力的一项检查：这次运行新发现它在去掉被排除部分的原版上失败，跑了两次、两次失败的方式相同，而在未改动的原版上通过；基线的树无法把检查归因时，这样的检查同样算作问题。此后作业没有调用过作者。可以取消这个作业、改正选择后另起一个（保留那项能力、声明依赖、把文件移到保留的能力里，或者把它列为 carry）；也可以续跑：作业带着已经发现的问题继续。之后候选版本如果只是像范围基线里那样让某项检查失败，这项检查不会交给作者去修，交付时记为缺口；如果基线的树里有保留的文件无法导入，就没有检查归因于范围，每项检查仍由作者负责修到通过。有多少项问题、涉及哪些能力，见作业的事件；作业的 scope-baseline.json 里记着这些检查和各自缺的东西、保留代码里用到被排除名字的位置，以及无法导入的保留文件。",
    "Scope baseline": "范围基线",
    "{n} or more": "至少 {n}",
    "not reported": "未上报",
    "retained checks that fail without what the selection removes: {n}": "去掉被排除的部分后失败的保留检查：{n} 项",
    "checks that fail there, attributed to nothing: {n}": "在那棵树里失败、但没有归因的检查：{n} 项",
    "kept files that cannot be imported or read in the tree: {n}": "在那棵树里无法导入或读不出来的保留文件：{n} 个",
    "no retained check fails there; kept code uses removed names": "没有保留检查在那里失败；但保留的代码用到了被排除的名字",
    "no retained check is said to fail for the scope; {n} gave no verdict there": "没有保留检查被判定为因范围而失败；另有 {n} 项在那里没有给出结论",
    "no retained check is said to fail for the scope; {n} failed there without being confirmed or gave no verdict":
      "没有保留检查被判定为因范围而失败；另有 {n} 项在那里失败但没有得到确认，或者没有给出结论",
    "no retained check fails without what the selection removes": "去掉被排除的部分后，没有保留检查失败",
    "the tree could not be prepared: no check ran in it": "那棵树没能准备好：没有检查在里面运行",
    "no check gave a verdict in the tree": "没有检查在那棵树里给出结论",
    "no retained check is said to fail for the scope; {n} failed in the tree without being confirmed":
      "没有保留检查被判定为因范围而失败；有 {n} 项在那棵树里失败，但没有得到确认",
    "the newest run ended without a result": "最近一次运行没有得出结果",
    "Fail on the original once the removed capabilities are taken out: {checks}, {cases} lost": "把被排除的能力从原版里去掉后失败：{checks}，丢失 {cases}",
    "Fail in the tree and are attributed to nothing: {checks}; each stays its author's to make pass":
      "在那棵树里失败、但没有归因：{checks}；每一项仍由作者负责修到通过",
    "What the failing checks miss belongs to the removed capabilities: {ids}": "失败的检查缺的东西属于这些被排除的能力：{ids}",
    "Kept files that still import removed code where they are imported: {n}; while there is one, no check is attributed to the scope":
      "被导入时仍然导入被排除代码的保留文件：{n} 个；只要有一个，就没有检查归因于范围",
    "Kept files that could not be read for what they import: {n}; while there is one, no check is attributed to the scope":
      "读不出导入了什么的保留文件：{n} 个；只要有一个，就没有检查归因于范围",
    "Places in kept code that use a name of a removed capability: {n}": "保留的代码里用到被排除能力的名字的位置：{n} 处",
    "Places in kept code that use a name of a removed capability: {n}; failing as soon as their module is imported: {failing}":
      "保留的代码里用到被排除能力的名字的位置：{n} 处；其中模块一被导入就失败的：{failing} 处",
    "with the designed tests": "带设计出的测试",
    "with the original's checks": "只有原版的检查",
    "The newest run ({batch}) found more than a job goes on with by itself and stopped the job for its owner":
      "最近一次运行（{batch}）发现的问题超过了作业自己继续的上限，作业停下来等 owner",
    "The newest run ({batch}) could not be made": "最近一次运行（{batch}）没能完成",
    "The newest run ({batch}) could not be made: {why}": "最近一次运行（{batch}）没能完成：{why}",
    "The newest run ({batch}) could not prepare its tree as a candidate is prepared: {recipes} did not pass there, and no check ran":
      "最近一次运行（{batch}）没能像准备候选版本那样准备好它的树：{recipes}在那里没有通过，没有检查运行",
    "The newest run ({batch}) could not prepare its tree as a candidate is prepared, and no check ran: {why}":
      "最近一次运行（{batch}）没能像准备候选版本那样准备好它的树，没有检查运行：{why}",
    "The newest run ({batch}) could not prepare its tree as a candidate is prepared, and no check ran":
      "最近一次运行（{batch}）没能像准备候选版本那样准备好它的树，没有检查运行",
    "In the newest run ({batch}) no check gave a verdict in the tree": "最近一次运行（{batch}）里，没有检查在那棵树里给出结论",
    "In the newest run ({batch}), {checks} failed in the tree once and not the same way in a second run there, so not for the scope":
      "最近一次运行（{batch}）里，{checks}在那棵树里失败了一次，在那里再跑一次时没有以同样的方式失败，所以不算范围造成的",
    "In the newest run ({batch}), {checks} failed in the tree once and gave no verdict in a second run there":
      "最近一次运行（{batch}）里，{checks}在那棵树里失败了一次，在那里再跑一次时没有给出结论",
    "In the newest run ({batch}), {checks} failed in the tree and no run on the unchanged original confirmed that, so not for the scope":
      "最近一次运行（{batch}）里，{checks}在那棵树里失败，但在未改动的原版上再跑一次没有得到确认，所以不算范围造成的",
    "In the newest run ({batch}), {checks} gave no verdict in the tree": "最近一次运行（{batch}）里，{checks}在那棵树里没有给出结论",
    "an error in the step itself": "这一步自身出错",
    "the verifier's own files could not be told": "无法确定哪些是验证方自己的文件",
    "the tree could not be built": "那棵树没能建出来",
    "a preparation recipe did not pass there": "有准备步骤在那里没有通过",
    "a preparation recipe changed the tree's files": "有准备步骤改动了那棵树里的文件",
    "the compute node for its checks could not be used": "跑检查的计算节点用不了",
    "the original was not as it was afterwards": "运行之后原版和之前不一样了",
    "Left out of the tree: source files {source}, resource files {resources}; import statements that only bring them in: removed {removed}, shortened {shortened}, in kept files {files}":
      "那棵树里去掉的：源文件 {source} 个，资源文件 {resources} 个；只为引入它们的导入语句：删掉 {removed} 条，缩短 {shortened} 条，涉及保留的文件 {files} 个",
    "The original without what the selection removes, with the retained checks run in it as on a candidate. Where a candidate fails a check only as the check fails there for the scope, the check is not sent to an author and is a gap of the delivery. The job's scope-baseline.json names the checks, the places in kept code and the kept files":
      "原版去掉被排除的部分后得到的树，保留的检查在里面像在候选版本上一样运行。候选版本如果只是像那里因范围而失败那样让某项检查失败，这项检查不会交给作者，交付时记为缺口。这些检查、保留代码里的位置和保留的文件，都记在作业的 scope-baseline.json 里",
    "Set aside for the scope": "因范围而搁置的检查",
    "No retained check set aside for the scope": "没有保留检查因范围而搁置",
    "{checks} set aside for the scope: each a gap of this delivery, never a passed check": "{checks}因范围而搁置：每一项都是这次交付的缺口，不算通过的检查",
    "no retained check of the delivered candidate was set aside": "交付的候选版本没有保留检查被搁置",
    "Set aside in the delivered candidate's comparison: {checks}": "在交付的候选版本的比较里被搁置：{checks}",
    "The scope baseline of the freeze found {checks} failing for the scope, {cases} lost": "冻结阶段的范围基线发现 {checks}因范围而失败，丢失 {cases}",
    "Failed in the scope baseline's tree and attributed to nothing: {checks}; each stayed a criterion of every candidate":
      "在范围基线的树里失败、但没有归因：{checks}；每一项对每个候选版本仍然是验收标准",
    "Kept files that could not be imported or read in that tree: {n}; while there is one, no check is attributed to the scope":
      "在那棵树里无法导入或读不出来的保留文件：{n} 个；只要有一个，就没有检查归因于范围",
    "A retained check that the delivered candidate fails only as the original fails it without what the selection removes is no criterion of it: no author is asked to repair such a failure, and the delivery carries the check as a gap (original coverage or baseline incomplete), never as a passed check, so it is completed with gaps at best":
      "交付的候选版本如果只是像去掉被排除部分后的原版那样让某项保留检查失败，这项检查就不是它的验收标准：这样的失败不会让作者去修，交付把这项检查记为缺口（原版的覆盖或基线不完整），不算通过的检查，所以最多是“完成但有缺口”",
    "Excluded": "已排除", "Also removed": "随之移除", "Added beyond the core preset": "核心预设之外加选", "none": "无",
    "Detailed progress": "详细进度", "Overview": "总览", "Back to the overview of this run": "回到本次运行的总览",

    "Selection page · this run's owner-configured review. Choose capabilities, then press": "选择页面 · 本次运行由所有者配置的审阅。选好能力后点击",
    ".": "。", "Capability selection": "能力选择",
    "Local copy": "本地副本", "The delivered code as a standalone repository in the working directory, saved once": "交付的代码，作为独立仓库保存在工作目录中（只保存一份）",
    "Open on GitHub": "在 GitHub 上打开", "Upload to GitHub": "上传到 GitHub",
    "Create a private GitHub repository named {name} and push this copy?": "要创建名为 {name} 的私有 GitHub 仓库并推送这份副本吗？",
    "Working…": "处理中…", "The action failed": "操作失败",
    "Delivered with failures": "已交付（有未通过测试）", "no progress for 3 rounds": "连续 3 轮没有进展",
    "too little time left": "剩余时间不足", "token limit reached": "已达 token 上限", "checks left inconclusive": "检查结果不确定",
    "Restore the best candidate": "恢复最好的候选版本", "Restore the candidate with the fewest failures": "恢复未通过测试最少的候选版本",
    "Unresolved failures": "未解决的失败", "{tests} in {checks}": "{checks}中的 {tests}", "{checks} without test names": "{checks}没有测试名",
    "Candidate defect": "候选版本缺陷",
    "Repair stopped after {n} rounds without progress; the candidate with the fewest failures was delivered":
      "连续 {n} 轮修复没有进展，已交付未通过测试最少的版本",
    "Repair stopped at the author-attempt limit; the candidate with the fewest failures was delivered":
      "修复已达作者调用次数上限，已交付未通过测试最少的版本",
    "Repair stopped at the owner's limit on behavior repairs; the candidate with the fewest failures was delivered":
      "修复已达行为修复次数上限，已交付未通过测试最少的版本",
    "Repair stopped with too little time left for another author call; the candidate with the fewest failures was delivered":
      "剩余时间不足以再调用作者，修复已停止，已交付未通过测试最少的版本",
    "Repair stopped at the owner's token limit; the candidate with the fewest failures was delivered":
      "修复已达 owner 的 token 上限，已交付未通过测试最少的版本",
    "Repair stopped with checks the candidate left inconclusive; the candidate with the fewest failures was delivered":
      "候选版本留下结果不确定的检查，修复已停止，已交付未通过测试最少的版本",
    "Repair stopped on the controller's advice; the candidate with the fewest failures was delivered":
      "按 controller 的建议停止修复，已交付未通过测试最少的版本",
    "controller advised stopping": "controller 建议停止", "controller-focused repair": "controller 指定重点的修复",
    "controller restored the accepted candidate": "controller 恢复了已验收的版本",
    "controller restored the best candidate": "controller 恢复了最好的版本",
    "Controller": "Controller", "not consulted yet": "尚未咨询",
    "{rounds}/{max} rounds · {calls} calls · {steps} mainline steps": "{rounds}/{max} 轮 · {calls} 次调用 · 主线 {steps} 步",
    "adopted from a workspace": "采用实现工作区的代码，未调用作者", "adopted": "采用工作区",
    "{n} in implementation workspaces": "其中 {n} 次在实现工作区",
    "The controller chooses each round's tool calls; when it cannot answer, the mainline takes the step":
      "每一轮由 controller 选择要调用的工具；它无法回答时，由主线走这一步",
    "Round {n}: {outcome}": "第 {n} 轮：{outcome}",
    "invalid answer": "回答无效", "agent unavailable": "agent 不可用", "mainline from here": "此后走主线",
    "over budget": "超出预算", "usage unknown": "用量未知",
    // the run ledger of a controller job
    "Review": "审查", "Merge saved candidates": "合并已保存的候选版本",
    "Candidates": "各候选版本", "Candidate": "候选版本", "Made by": "产生方式", "Delivery checks": "交付检查", "Behavior": "行为验收",
    "Controller rounds": "Controller 各轮", "Answer": "回答", "Calls": "调用", "Advice": "建议", "Verify": "验证", "Stop": "停止", "Pause": "暂停",
    "Tokens": "token", "{tokens} tokens": "{tokens} token", "{tokens} tokens · {cached} cached input": "{tokens} token · 其中缓存输入 {cached}",
    "author · {mode}": "作者 · {mode}", "restore of {id}": "恢复自 {id}", "merge of {parts}": "合并 {parts}", "workspace {parts}": "工作区 {parts}",
    "current": "当前", "selected": "已选定", "not accepted": "未通过验收", "answered": "已回答", "followed": "已采纳", "not followed": "未采纳",
    "Selected candidate": "选定的候选版本", "Contract": "契约", "{contract} · requirements {requirements}": "{contract} · 要求 {requirements}",
    "Owner revision": "owner 版本", "Environment revisions": "环境版本", "candidate {candidate} · original {original}": "候选 {candidate} · 原版 {original}",
    "Operation {id}: {tool}": "操作 {id}：{tool}", "background": "后台",
    "Started and not ended: running while its worker lives, interrupted once that stopped; nothing is known of what an interrupted operation did":
      "已开始但未结束：worker 还在时为进行中，worker 停止后为已中断；被中断的操作做了什么无从得知",
    "Question {id}": "问题 {id}", "Not answered yet: answer it with nanolize job-answer; an answer is guidance, never a pass":
      "尚未回答：用 nanolize job-answer 回答；回答只是指导，绝不算通过",
    "Revision request {id}": "修订请求 {id}", "The job's last event": "job 的最后一条事件",
    "Flagged check {id}": "被标记的检查 {id}",
    "The controller suspects this check of over-constraining the rewrite: it changes no verdict, and only the owner can act on it":
      "controller 怀疑这项检查约束过度：它不改变任何判定，只有 owner 能处理",
    "evidence {ids}": "证据 {ids}",
    // decision 28: a delivery that selected the current candidate itself; decision 26: evidence of the same code
    "selected by the delivery": "由交付自动选定", "selected by the delivery itself, as no candidate was selected": "没有选定的候选版本，由交付自动选定",
    "{evidence} · reused from {id}": "{evidence} · 复用自 {id}",
    "Reused: observed on another candidate with the same files, contract, revisions and check environment. The job's tools count it for this candidate, so it was not observed again.":
      "复用：在文件、契约、版本和检查环境都相同的另一个候选版本上观察到。job 的工具把它算作这个候选版本的证据，所以没有重新观察。",
    // deliver(require): a delivery held back, with what it would have been and its gaps
    "Delivery held back: require {require}": "交付被拦下：require {require}", "would be {status}": "交付的话会是 {status}",
    "round {n}": "第 {n} 轮", "{n} earlier deliveries held back": "更早还有 {n} 次交付被拦下",
    "Not delivered and nothing changed: the delivery acceptance report fell short of what the call required. Each gap says whether a tool of the job can still close it.":
      "没有交付，也没有改动任何东西：交付验收报告没达到这次调用的要求。每个缺口都写明了 job 的工具还能不能补上。",
    "an observed failure": "观察到的失败", "an observed failure no repair is left for": "观察到的失败，已没有修复次数可用",
    "a tool can still close it": "工具还能补上", "no tool of the job can close it": "job 的工具补不上",
    "excluded by the owner: {ids}": "owner 排除的：{ids}", "stale baseline: {why}": "基线已过期：{why}",
    "their batch got no GPU: {ids}": "所在批次没有申请到 GPU：{ids}",
    "any delivery": "任何交付", "no observed failure": "没有观察到的失败",
    "no gap a tool can still close": "没有工具还能补上的缺口", "a succeeded delivery": "交付成功",
    "No passing full comparison of the current code": "当前代码没有通过的全量比较", "Retained checks without a passing verdict": "有保留检查没有通过的结论",
    "Owner delivery checks not passed": "owner 的交付检查没有通过", "Installation not passed": "安装检查没有通过",
    "Unstable observations": "观察结果不稳定", "Original coverage or baseline incomplete": "原版的覆盖或基线不完整",
    "Candidate preparation not passed": "候选版本的准备步骤没有通过",
    "Behavior obligations incomplete": "行为义务不完整", "Left-out original tests not verified": "转换时留下的原始测试没有验证",
    "Performance not preserved": "性能没有保持", "Performance not measured": "性能未测量", "the performance comparison": "性能比较",
    "Code size not measured": "代码规模没有测出", "Candidate not selected": "候选版本没有选定",
    "Blocked questions not settled": "有标为 blocked 的问题没有了结",
    // controller rounds: conditions, receipts and delegation to the mainline (run_flow: when, follow)
    "if call {n} ended {outcomes}": "仅当第 {n} 个调用的结果是 {outcomes}",
    "the mainline up to {stage}: {steps}": "主线走到 {stage}：{steps}", "then the mainline up to {stage}: {steps}": "然后主线走到 {stage}：{steps}",
    "no step": "没有走任何一步", "stopped: {why}": "停下：{why}", "still delegating": "仍在委托中",
    "the owner acted": "owner 做了操作", "the job was resumed, and a resumed job asks the controller again": "job 已续跑，续跑后会重新询问 controller",
    "it took {n} steps, as many as it may": "已走满 {n} 步",
    "{tool} ended {word}, which the mainline does not go on from": "{tool} 的结果是 {word}，主线不会接着走",
    "the mainline stops here": "主线在这里停止", "the mainline's next step, {tool}, is past {stage}": "主线的下一步 {tool} 超出了 {stage}",
    "the advice decides {action}, which is the controller's to choose": "建议的下一步是 {action}，这要由 controller 决定",
    "the controller was asked again": "重新询问了 controller", "the job ended ({status})": "job 已结束（{status}）",
    "the controller was not asked again ({outcome})": "没有再询问 controller（{outcome}）",
    "its batch did not run to its end ({tool}: {word})": "这一批没有走到底（{tool}：{word}）",
    "the job waits for its owner": "job 在等 owner",
    // stage 03: every call of a design, and why one did not run
    "Call {n}": "第 {n} 次调用", "leaves {ids}": "叶节点 {ids}", "every open leaf": "所有尚缺测试的叶节点", "designed for {ids}": "为 {ids} 设计",
    "not run: {reason}": "未运行：{reason}",
    "Before the seal a controller job may design again, for the leaves still open; each call that ran designers keeps its own record.":
      "封存之前，controller job 可以针对仍缺测试的叶节点再次设计；每次运行了 designer 的调用都单独记录。",
    "captured {id}": "重新采集了 {id}", "every leaf has a valid test": "每个叶节点都有有效测试",
    "1 leaf still without a valid test": "还有 1 个叶节点没有有效测试", "{n} leaves still without a valid test": "还有 {n} 个叶节点没有有效测试",
    "Evidence of the same code": "同一份代码的证据", "{evidence} observed on {id}": "{evidence}在 {id} 上观察到",
    "the comparison": "比较", "the owner's delivery checks": "owner 的交付检查", "the installation": "安装检查",
    "Observed on another candidate with the same files, contract, revisions and check environment, and delivered on: nothing ran again for the delivered one":
      "在文件、契约、版本和检查环境都相同的另一个候选版本上观察到，交付就以它为据：交付的版本没有重新运行",
    // plan S7: what the freeze and comparison tools return, and where the job stands against delivery
    "none: no test design": "无：不设计测试",
    "Run by an earlier version of nanolize": "由 nanolize 的旧版本运行",
    "That version wrote test facts for its author and lent original source under another rule; what this page says of the author and of the freeze steps is this version's wording, not that job's":
      "那个版本会为作者写测试事实，并按另一套规则借出原版源码；本页关于作者和冻结步骤的说法是当前版本的措辞，不是那个作业当时的情况",
    "What the capability graph states; unknown behavior stays explicit": "功能图所陈述的内容；未知行为保持显式",
    "Original behavior and the contract are frozen.": "原版行为和契约已冻结。",
    "Authoring workspace": "编写工作区", "contract + knowledge · {files}": "契约 + 知识 · {files}",
    "original source lent in {calls} ({files})": "{calls}借阅了原版源码（{files}）",
    "New repository with the contract and knowledge; no original tests or history. Each author call is lent, read-only, the original's source of the capabilities it works on, and the files are taken back when the call ends":
      "只含契约和知识的新仓库；不含原版测试或历史。每次作者调用都以只读方式借到它负责的功能的原版源码，调用结束后收回",
    "A repair is told what a failed assertion compared": "修复调用会被告知失败的断言比较了什么",
    "first differing output line of {n} checks": "{n} 项检查的输出第一处不同的那一行",
    "A fresh runner reads the frozen contract, knowledge and bounded feedback, and the original's source of the capabilities it works on, lent read-only for the call":
      "全新的 runner 读取冻结的契约、知识和有界反馈，以及它负责的功能的原版源码（本次调用期间只读借阅）",
    "Baseline with the designed tests": "带上设计出的测试的基线", "to be captured": "待采集",
    "designed tests dropped: {why}": "设计出的测试已被丢弃：{why}", "designed tests dropped after the capture": "设计出的测试在采集后已被丢弃",
    "the original changed during the capture": "采集期间原版发生了变化", "they broke a check of the project": "它们让项目自己的一项检查失败了",
    "their own checks did not pass in the capture, or not the same way in every run": "它们自己的检查在这次采集中没有通过，或者各次运行的结果不一样",
    "1 designed file taken out again": "又取出了 1 个设计出的文件", "{n} designed files taken out again": "又取出了 {n} 个设计出的文件",
    "designed tests that stay: {n}": "留下的设计出的测试：{n}", "{what} ({why})": "{what}（{why}）",
    "After a design committed tests, the original's baseline is captured again as a step of its own before the seal":
      "设计提交了测试之后，原版的基线作为单独的一步重新采集，然后才封存",
    "its baseline is still to be captured": "它的基线还有待采集",
    "its files were dropped: {why}": "它的文件已被丢弃：{why}", "its files were dropped after the capture": "它的文件在采集后已被丢弃",
    "{n} files of the original not measured into the fingerprint": "原版有 {n} 个文件没有计入指纹",
    "captured again after a preparation": "准备之后会重新采集",
    "Needs you": "等你处理", "Notify me": "需要我时通知", "Notices on": "通知已开",
    "{h} h {m} min": "{h} 小时 {m} 分", "ran {time}": "共用时 {time}", "running for {time}": "已运行 {time}",
    "the knockouts have {time} more at most": "knockout 最多还有 {time}", "the knockouts' time is up: what is left is not assessed": "knockout 的时间已用完：剩下的不再评估",
    "an author session may run {time} at most": "单个 author 会话最长 {time}",
    "{n} done": "{n} 项已完成", "{n} skipped": "{n} 项已跳过", "Recorded values": "记录的数值",
    "Installation check": "安装检查", "a folder next to the project's own": "与项目目录同级的文件夹", "Report": "报告", "Open the report": "打开报告", ", ": "、",
    "Nothing failed. Not checked, because nothing is configured for it: {names}.": "没有失败。未检查（因为没有配置）：{names}。",
    "Acceptance criteria not confirmed: {names}.": "还没确认的验收条件：{names}。",
    "Recorded by the delivery as a gap: {names}.": "交付记录为缺口的：{names}。",
    "Something recorded in a form the page cannot read": "以本页面读不出的形式记录的缺口",
    "A desktop notice when the run needs you or has ended": "运行需要你处理或已结束时，发一条桌面通知",
    "Capturing the baseline: checks.": "正在采集基线：运行检查。",
    // how far a comparison's checks are (job.step_progress.checks, job_tools.verify._counting)
    "Comparing with the original: {done} of {total} checks done, up to {n} at once.": "正在与原版比较：{total} 项检查已完成 {done} 项，最多同时 {n} 项。",
    "Comparing with the original: {done} of {total} checks done, one at a time.": "正在与原版比较：{total} 项检查已完成 {done} 项，一次一项。",
    "Comparing with the original: {total} checks on a compute node.": "正在与原版比较：{total} 项检查在计算节点上运行。",
    "Capturing the baseline: the scope baseline (the retained checks, run on the original without what the selection removes).":
      "正在采集基线：范围基线（在去掉被排除部分的原版上运行保留的检查）。",
    "Capturing the baseline: {what}.": "正在采集基线：{what}。",
    "knockouts, {done} of {leaves} leaves": "敲除，{leaves} 个叶节点中已完成 {done} 个",
    "knockouts of {leaves} leaves on a compute node": "在计算节点上敲除 {leaves} 个叶节点",
    "Designing tests: {stage}, round {n}.": "正在设计测试：{stage}，第 {n} 轮。", "Designing tests: {stage}.": "正在设计测试：{stage}。",
    "Designing tests.": "正在设计测试。", "Designing tests, round {n}.": "正在设计测试，第 {n} 轮。",
    "designer sessions": "设计会话", "trial": "试跑", "review": "评审", "final trial": "最终试跑", "exclusion review": "排除项评审",
    "Readiness audit": "就绪审计结论", "Freeze steps": "冻结步骤", "Leaf test policy": "叶节点测试策略", 
    "A usable oracle": "可用的行为基准", "usable": "可用", "not usable": "不可用", "not judged under a diagnostic contract": "诊断契约下不作判断",
    "without a valid test: {ids}": "没有有效测试：{ids}", "{n} knockouts not evaluated": "{n} 个敲除未评估",
    "{n} docstring example cases pinned": "锁定了 {n} 个 docstring 示例用例",
    "The newest capture's verdict: a baseline the seal keeps is safe and has no problem that leaves it no oracle":
      "最近一次采集的结论：封存能保留的基线是安全的，并且没有让它失去基准作用的问题",
    "Caps certain at the seal": "封存时确定的状态上限", "Caps on the delivery": "交付的状态上限",
    "at best completed with gaps": "最多是完成但有缺口",
    "A cap keeps the delivery at completed with gaps at best: no tool of the job can close it":
      "上限让交付最多是完成但有缺口：job 的工具补不上它",
    "{n} tests": "{n} 个测试", "{n} cases": "{n} 个用例",
    "design on": "设计测试", "design off": "不设计测试", "strict": "严格", "knockouts: {scope}": "敲除：{scope}", "scenarios: {which}": "场景：{which}",
    "A delivery as round {n} began": "第 {n} 轮开始时的交付", "nothing deliverable": "没有可交付的", "best reachable: yes": "尽力可达：是",
    "best reachable: no": "尽力可达：否",
    "What a delivery would have given when the newest round began, as its context said before that round's calls ran; each gap says whether a tool of the job could still close it":
      "最近一轮开始时（它的调用运行之前）上下文所说的交付结果；每个缺口都写明 job 的工具当时还能不能补上",
    "the delivery selects the current candidate itself": "交付时会自动选定当前候选",
    "its own screen after it: {suite}": "之后它自己的筛查：{suite}", "best reachable": "尽力可达", "{n} closable": "{n} 个可补上",
    "Delivery then": "当时交付",
    // parallel mode (run_parallel_agents): the groups, their requests, the first implementation by layer
    "changed since {id}": "相对 {id} 改动的文件", "merge of parallel group {id}: {parts}": "合并并行组 {id}：{parts}",
    "request {n} of parallel group {id} ({kind})": "并行组 {id}（{kind}）的第 {n} 个请求", "split": "拆分", "speculate": "投机",
    "layer {n} of {of}": "第 {n} 层，共 {of} 层", "layers {list} of {of}": "第 {list} 层，共 {of} 层",
    "First implementation by layer": "按层的首次实现", "Layer {n}: {scopes}": "第 {n} 层：{scopes}", "not written yet": "还没有写",
    "First implementation, its scopes in their layers": "首次实现（各范围按所在的层列出）",
    "The layers say which scopes build on which. In parallel mode they are not written layer by layer: the authors write the scopes at the same time, in one group or two where the controller chooses no other order, each lent the original's source of what its scope builds on":
      "各层表示哪些范围依赖哪些范围。并行模式下并不按层编写：author 同时编写各个范围，controller 没有选择别的次序时分成一组或两组，每个 author 都借到它的范围所依赖部分的原版源码",
    "partly done": "部分完成",
    "A scope comes after the scopes it builds on; the scopes of one layer build on none of each other, so their authors can write them at the same time":
      "一个范围排在它所依赖的范围之后；同一层的范围互不依赖，所以它们的 author 可以同时编写",
    "Parallel groups": "并行组", "Parallel group {id}": "并行组 {id}", "round {n} · mainline": "第 {n} 轮 · 主线",
    "{n} at a time": "每次最多 {n} 个", "merged into {id}": "合并成 {id}", "no candidate: {why}": "没有候选版本：{why}",
    "no candidate": "没有候选版本", "kept {id}": "保留了 {id}", "none kept": "一个都没保留", "not compared yet": "还没有比较",
    "from {id}": "基于 {id}", "given back: no session counted": "已退还：没有会话计入",
    "every request done": "每个请求都完成了", "partly: a request failed, saved nothing or lost a path": "部分完成：有请求失败、没有保存或丢了路径",
    "its candidate was refused": "它的候选版本被拒绝", "no candidate made": "没有产生候选版本",
    "kept {paths}": "保留了 {paths}", "lost {paths} to request {n}": "{paths} 让给了请求 {n}",
    "removed {paths}, which the merge kept": "删除了 {paths}，合并时仍保留", "redone after a conflict by {id} ({outcome})": "冲突后由 {id} 重做（{outcome}）",
    "to be written again": "需要重写", "compared on {id}: {suite}": "在 {id} 上比较：{suite}", "kept": "保留",
    "{n} added": "新增 {n} 个", "{n} changed": "修改 {n} 个", "{n} removed": "删除 {n} 个", "no change": "没有改动",
    "writing": "编写中", "not started yet": "还没开始", "did not return": "没有返回", "stopped at the time limit": "到时间上限被停止",
    "Parallel group {id} ({kind})": "并行组 {id}（{kind}）", "{n} writing": "{n} 个在编写", "{n} not started yet": "{n} 个还没开始",
    "{n} ended": "{n} 个已结束",
    "the runner could not run": "runner 无法运行", "repair": "修复", "optimize": "优化", "implement": "实现", "not saved": "未保存",
    "{n} more conflicts": "还有 {n} 处冲突", "{n} more removed files": "还有 {n} 个被删除的文件",
    "Request": "请求", "Scope": "范围", "Role": "角色", "Status": "状态", "Changes": "改动", "Merge": "合并", "Comparison": "比较", "Session": "会话",
    "Not triggered: its condition was not met": "未触发：条件没有满足",
    "Rn · mainline: the mainline's steps that round n delegated": "Rn · 主线：第 n 轮委托给主线走的步骤",
    "Legend": "图例", "One under the other: at the same time (a parallel group's authors, a pair's draft job)":
      "上下叠放：同时进行（并行组里的各个 author、pair 的草稿作业）",
    "Stages": "阶段", "Steps": "步骤", "Failed or regressed": "失败或退化", "Done, no verdict": "完成，无好坏之分",
    "Not run, with gaps, blocked or waiting": "未运行、有缺口、被拦下或在等待",
    "chosen by the controller": "由 controller 选择", "the fixed order's step": "固定顺序给出的步骤", "the mainline's step": "主线给出的步骤",
    "called by the owner": "由 owner 调用",
    "Rewritten without a valid test": "没有有效测试却照样重写", "an author rewrote them, and no check of the job fails when that code is wrong": "由作者重写；这些代码写错了，作业里没有任何检查会失败",
    // kept code, what an edition leaves out, what the size figures are made of, a pair on one machine
    "1 capability": "1 项功能", "{n} capabilities": "{n} 项功能", ": {names}": "：{names}", "; ": "；",
    "Kept as the original's": "原样保留", "no gap of the delivery": "不算交付的缺口",
    "You named it": "你指定的", "By the rule": "按规则", "Data tables": "数据表", "Single files": "单独列出的文件", "The environment": "环境的原因", "No such hardware on this machine": "本机没有这种硬件",
    "No valid test": "没有有效测试", "Kept code needs it": "保留的代码还要用", "The selected scope needs it": "所选范围需要它",
    "No reason recorded": "没有记录原因",
    "repair the test environment and run again": "修好环境再跑一次",
    "each of them verified by a check": "每一项都有检查在验证", "none of them verified by a check on this machine": "本机没有检查能验证其中任何一项",
    "{verified} of them verified by a check, {unverified} by none": "其中 {verified} 项有检查在验证，{unverified} 项没有",
    "The original's files, byte for byte: no author writes them, and neither side of the rewritten part's figure counts them. Kept code is reported here and is no gap of a delivery, whatever it is kept for; a name that a kept file imports from rewritten code and that is gone is one":
      "原版的文件，逐字节相同：没有作者改写它们，重写部分的比例两边都不算它们。保留的代码在这一栏单独报告，不管为什么保留，都不算交付的缺口；保留的文件从重写的代码里导入的名字如果没了，才算缺口",
    "kept files of no declared capability (a data table, a resource): {n}": "不属于任何声明的功能的保留文件（数据表、资源文件）：{n}",
    "files the manifest lists to keep that went with capabilities the selection leaves out: {n}": "清单里列为保留、但随没选中的功能一起去掉的文件：{n}",
    "named in carry=, or kept on the review page": "写在 carry= 里，或在选择页上勾选了原样保留", "device kernel code that carry=auto found": "carry=auto 认出的设备内核代码",
    "a module of it does not import here": "它的模块在本机导入不了", "its check fails on the original": "它的检查在原版上就失败",
    "its check ran no case on the original": "它的检查在原版上没有执行任何用例", "it needs a GPU that cannot be had": "需要 GPU，而本机拿不到",
    "every test case of it is skipped on this machine": "它的测试用例在本机全部被跳过",
    "its test cases are all skipped: a package is not installed": "测试用例全部被跳过：缺少依赖包",
    "its test cases are all skipped and the cause cannot be read": "测试用例全部被跳过，原因读不出来",
    "its GPU batch did not start in time (the queue was busy)": "GPU 批次没在等待时限内启动（队列忙）",
    "its check was stopped by another process on both of its starts": "它的检查两次启动都被别的进程终止",
    "run again: another process stopped their checks, and nothing is to be repaired": "重新运行即可：是别的进程终止了它们的检查，没有要修的",
    "Kept without a decision: {names}": "未能判断而保留：{names}",
    "nothing was found that needs them; checks that stay and do not say what they need: {n}": "没发现有什么需要它们；留下来、但没说明自己需要什么的检查：{n} 个",
    "Other files of the original that are not in the delivery (documents, licences, examples, data, configuration)": "原版里不在交付里的其他文件（文档、许可证、示例、数据、配置）",
    "other files not in the delivery: {n}": "不在交付里的其他文件：{n}",
    "other files in the delivery that differ from the original's: {n}": "在交付里、但内容和原版不同的其他文件：{n}",
    "a check's run": "检查的一次运行",
    "Listed as not in this edition, but selected": "列为不在这一版、但仍被选中",
    "The selection keeps capabilities that the manifest lists as not in this edition: they are in it, and the job settles them when its freeze ends": "所选范围里留着清单标为“这一版不包含”的功能：它们在这一版里，由作业在冻结结束时处理",
    "+{n} more paths": "另有 {n} 个路径未列出", "the list could not be made: {why}": "候选列表未能生成（{why}）",
    "the rule did not finish in its time": "超时", "the tree could not be read": "无法读取",
    "its checks ask for more GPUs than this machine or any node has": "它的检查要的 GPU 比本机和任何节点都多",
    "compiled code that no knockout reaches": "编译代码，敲除测试够不到", "no valid test when the freeze ended": "冻结结束时没有有效测试",
    "kept code imports it": "保留的代码导入了它", "code or a check of the selected scope needs it": "所选范围里的代码或检查需要它",
    "Not in this edition: {names} (cannot be verified on this machine).": "这一版不包含：{names}（本机没法验证）。",
    "To keep them, write untested=keep or put their paths into carry=.": "要留下，写 untested=keep 或把路径写进 carry=。",
    "Not in this edition": "这一版不包含", "cannot be verified on this machine": "本机没法验证",
    "left out before Submit": "提交前就没有选入", "left out when the freeze ended": "冻结结束时由作业去掉",
    "Capabilities that nothing on this machine can verify are left out under untested=drop (the default, untested=keep, keeps them as the original's code): no gap of the delivery, like a capability the review deselects, and their tokens are no compression. A capability that kept code imports is never left out, nor is a path under carry=":
      "本机没法验证的功能，按 untested=drop 不放进这一版（默认是 untested=keep，按原样保留）：和评审页上没选的功能一样，不算交付的缺口；它们的 tokens 也不算压缩。保留的代码要导入的功能不会被去掉，写在 carry= 里的路径也不会",
    "Rewritten part": "重写部分的比例", "the job's own figure: the kept files count on neither side": "作业自己的数：两边都不含原样保留的文件",
    "Whole repository": "整个仓库的比例", "of the whole original, kept files counted on both sides": "相对整个原版，原样保留的文件两边都算进去",
    "Where the tokens went": "体积分三部分", "only what was rewritten smaller is compression": "只有“重写变小的”才是压缩",
    "rewritten smaller: {saved} tokens fewer ({before} → {after})": "重写变小的：少了 {saved} tokens（{before} → {after}）",
    "rewritten larger: {added} tokens more ({before} → {after})": "重写后变大的：多了 {added} tokens（{before} → {after}）",
    "not in this edition: {tokens} tokens": "这一版不包含的：{tokens} tokens", "kept as the original's: {tokens} tokens": "原样保留的：{tokens} tokens",
    "what authors rewrote smaller: this is the compression": "代码被重写得更小而少掉的：这才是压缩",
    "gone with capabilities this edition does not include: not compression": "因为功能这一版不包含而少掉的：不算压缩",
    "in the original and in the delivery alike, outside the ratio": "两边都在，不算进比例",
    "Size, part by part": "体积：两个比例和三部分",
    "The rewritten part's figure is the job's own: what authors wrote against the original of it, with the kept files on neither side. The whole repository's figure counts the kept files on both sides. Tokens that went with a capability this edition does not include are no compression":
      "重写部分的比例是作业自己的数：作者写出来的代码对比它们的原版，两边都不含原样保留的文件。整个仓库的比例把原样保留的文件两边都算进去。因为功能这一版不包含而少掉的 tokens 不算压缩",
    "Pair on this machine": "本机配对", "both jobs run on this machine": "两个作业都在本机",
    "processes: each session in a process space of its own": "进程：独立进程空间",
    "processes: kept apart by an instruction in every session's prompt": "进程：靠提示词约束",
    "This job freezes the contract and verifies; the draft job writes the first implementation on a second copy at low priority and runs no check that declares GPUs. Each job's state, copy and temporary files are private paths":
      "本作业冻结并验收；草稿作业同时在第二个副本上以低优先级写第一版，不跑声明了 GPU 的检查。两个作业各自的状态、仓库副本和临时目录都是私有路径",
    "Where no scheduler is installed the two jobs of a pair run on this machine. Processes are separated where the machine can give each session a process space of its own; where it cannot, every session of both jobs is told to leave other processes alone, a check that ended by a signal is run again once before it counts, and the commands the sessions ran are read once when the job delivers. That reading is a report and never a gate":
      "没有调度器时，配对的两个作业都在本机运行。机器能给每个会话独立的进程空间时就隔离进程；不能时，两个作业的每个会话都被告知不要碰别的进程，被信号结束的检查重跑一次才算数，会话跑过的命令在作业交付时读一次。这次读取只是报告，不是门槛",
    "Every session runs in a process space of its own: it cannot see the other job's processes": "每个会话都在独立的进程空间里：看不到另一个作业的进程",
    "Every session is told in its prompt not to look at or stop processes it did not start: an instruction, not a wall":
      "每个会话的提示词里都写了：不要查看或停掉不是自己启动的进程。这是提示，不是隔离",
    "Sessions' commands read (sessions: {sessions}, commands: {commands}): listing or inspecting processes: {looked}; stopping processes by name or pattern: {named}; signalling a process id: {own}":
      "会话有没有看过或动过别的进程：读了 {sessions} 个会话的 {commands} 条命令：查看进程 {looked} 条，按名字结束进程 {named} 条，按进程号发信号 {own} 条",
    "Sessions' commands read (sessions: {sessions}, commands: {commands}): none lists, inspects or signals processes":
      "会话有没有看过或动过别的进程：读了 {sessions} 个会话、{commands} 条命令；没有一条查看或动过进程",
    "stops by name or pattern": "按名字或模式结束进程", "signals a process id": "按进程号发信号", "lists or inspects processes": "查看进程",
    "The sessions that listed, inspected or signalled processes · {n}": "查看过或动过进程的会话 · {n}",
    "main job": "主作业", "draft job": "草稿作业", "the baseline": "基线", "the test design": "测试设计", "the performance measurement": "性能测量",
    "Whether a session looked at or touched other processes is read once, when the job delivers": "会话有没有看过或动过别的进程，在作业交付时读一次",
    "of a capability the selection leaves out: no author writes it": "来自没选中的功能：没有作者写它", "A hint, no gap": "只是提示，不是缺口",
    "undecided: {n}": "读不出结论的名字：{n} 个", "signal {n}": "信号 {n}", "Runs started a second time · {n}": "重跑的运行 · {n}",
    "Runs stopped by a signal and started once more: main job, original {a} / candidate {b}; draft job, original {c} / candidate {d}":
      "因进程被信号终止而重跑：主作业 原版 {a} 次 / 候选 {b} 次，草稿作业 原版 {c} 次 / 候选 {d} 次",
    "A session was not isolated as recorded": "有会话没有按记录的方式隔离",
    "{n} tokens": "{n} tokens",
    "Checks that ended by a signal and were run again once: {n}": "被信号结束、因此重跑了一次的检查：{n}",
    "No gate decision was lost to time or to instability beside the draft job": "没有判定因为超时或不稳定而在草稿作业旁边丢掉",
    "Gate decisions lost to time or to instability beside the draft job: {n}": "在草稿作业旁边因为超时或不稳定而丢掉的判定：{n}",
    "Lost beside the draft job · {n}": "草稿作业旁边丢掉的判定 · {n}",
    "Names between kept files and rewritten code": "保留文件和重写代码之间的名字检查", "Names that kept files import are missing": "保留的文件导入的名字缺失",
    "kept files checked: {n}": "检查过的保留文件：{n}", "names missing in rewritten files: {n}": "重写的文件里缺的名字：{n}",
    "no name missing": "没有缺的名字", "repaired by an author: {n}": "作者修好的：{n}",
    "The kept files are the same byte for byte and their names were checked; their behavior beside the rewritten code is not verified on this machine":
      "保留的文件逐字节相同，名字查过；它们和重写的代码放在一起的行为在本机没有验证",
    "Every name a kept file imports from a rewritten file has to exist there. The check reads the plan's import table and imports or runs nothing, so it also reaches code this machine cannot load. It does not see a name used as an attribute, an import built at run time, or how the two behave together. A name that stays missing is a gap of the delivery; a kept file is never changed":
      "保留的文件从重写的文件里导入的每一个名字，都要在那里存在。检查依据的是计划里的导入表，不导入、不运行任何东西，所以本机加载不了的代码也查得到。它查不到的：当作属性来用的名字、运行时拼出来的导入、两边放在一起的行为。最后还缺的名字记为交付的缺口；保留的文件永远不改",
    "{file} imports {name} from {source}, which no longer defines it": "{file} 从 {source} 导入 {name}，而那里已经没有这个名字",
    "Keep next time": "下次建议保留的路径", "the job could not make this code work rewritten": "作业没能让这些代码在重写之后通过",
    "no path can be named": "给不出路径",
    "{n} failed performance criteria name no capability (numbers of the project's own benchmark command): no path can be named for them": "有 {n} 个没达标的性能指标没有对应到具体功能（项目自带基准命令的数字）：给不出路径",
    "kept Python files that could not be read: {n}": "读不了的保留 Python 文件：{n} 个",
    "Not listed: {source} helper names only the original's own code used, {check} names a kept check's file spells, {hidden} names of private modules, {moved} names now defined in another module": "没有列出的：只被原版自己的代码用到的辅助名字 {source} 个、保留的检查文件里出现过的名字 {check} 个、私有模块里的名字 {hidden} 个、换到别的模块定义的名字 {moved} 个",
    "Add these paths to carry= for the next run: the job could not make this code work rewritten": "下次运行把这些路径写进 carry=：作业没能让这些代码在重写之后通过",
    "its preparation failed twice": "它的准备步骤失败了两次", "its performance still failed after the repairs": "修复之后性能仍然不达标",
    "Candidates to keep": "候选", "carry=auto would keep: {what}": "carry=auto 会保留的：{what}", "other compiled code: {what}": "其他编译代码：{what}",
    "Not kept in this run. To keep any of it next time, type the text of its row": "这次没有保留。下次想保留，照着那一行的文字写",
    "What carry=auto would keep (device kernel code), the other compiled code and the data tables that are not kept unasked, as far as this delivery does not hold them as the original's: an author rewrote them, or they left with their capability":
      "carry=auto 会保留的（设备内核代码）、其他编译代码，以及没有自动保留的数据表里，这次交付没有按原样保留的那些：要么由作者重写了，要么随所属的功能一起没有放进这一版",
    "device kernel code": "设备内核代码", "compiled code without device source": "不含设备源码的编译代码", "kernel code for the processor": "面向处理器的内核代码",
    "under a decorator of a library that may compile kernels": "用了某个可能编译内核的库的装饰器", "a data table": "数据表", "data tables: {what}": "数据表：{what}",
    "not in this edition: {names}": "这一版不包含：{names}", "to keep it, write {text}": "想保留就写 {text}",
    "What this delivery lacks against the original": "相对原版少了什么",
    "A static record for its reader, made from the two trees: no gate, and no author sees it": "给使用者看的一份静态记录，对照两棵目录树得出：不是门槛，也不给作者看",
    "Files with no file at the same path": "同一路径上没有文件的", "Module paths that are gone": "没了的模块路径",
    "an import by the old path fails": "按旧路径导入会失败", "Public names defined nowhere": "哪里都没有定义的公开名字",
    "only those no kept code uses": "只列保留的代码和检查都不用的", "Functions whose decisions by hardware or platform changed": "硬件或平台判断变了的函数",
    "worth a look, and no finding: a branch that moved to another function or merged with another test counts as fewer":
      "请看一眼，不是结论：分支挪到别的函数里、或者和另一个判断合并，在这里都算变少",
    "Names the contract names that the delivery does not have": "合同点名、但交付里没有的名字",
    "Names the contract names that the delivery does not have: {n}": "合同点名、但交付里没有的名字：{n}",
    "about {tokens} tokens": "约 {tokens} tokens",
    "files: {files} · module paths: {modules} · public names: {names} · functions that decide less by hardware or platform: {functions} (worth a look)":
      "少了 {files} 个文件、{modules} 个模块路径、{names} 个公开名字；{functions} 个函数里对硬件或平台的判断变少（请看一眼）",
    "the static comparison found no file, module path or public name that is gone": "静态对比没有发现少掉的文件、模块路径或公开名字",
    "Not computed: {reason}": "没有算出来：{reason}", "nothing is said here of what the delivery lacks": "这里对交付少了什么没有任何结论",
    "the comparison passed its time limit": "对比超过了时限", "the Python files to read are too large": "要读的 Python 文件太大",
    "Git could not read the original's or the delivered commit": "Git 读不到原版或交付的提交",
    "the plan names no commit of the original or no selected file": "计划里没有原版提交或选中的文件", "the comparison itself failed": "对比本身出错",
    "function": "函数", "class": "类", "constant": "常量", "method": "方法",
    "nothing else of the original uses it": "原版里没有别处用它",
    "only code this run did not select, or tests it did not run, use it": "只有这次没选中的代码或没跑的测试在用",
    "a kept file still uses it, and may fail for it": "原样保留的文件还在用它（那个文件可能因此出错）",
    "defined nowhere in the delivery": "交付里哪里都没有定义", "the name is there, and the module path the contract writes is gone": "名字还在，但合同写的模块路径没有了",
    "device strings": "设备字符串", "the framework's device calls": "框架的设备接口", "platform tests": "平台判断", "guarded imports of a vendor's SDK": "厂商 SDK 的 import",
    "its names are now in {file}: {names}": "名字现在在 {file}：{names}", "defined nowhere: {names}": "哪里都没有定义：{names}",
    "the contract names {n} names under this path": "合同在这个路径下点名了 {n} 个名字",
    "statements outside functions": "函数之外的语句", "decisions {before} → {after}": "判断 {before} → {after}", "no function of that name": "没有同名函数",
    "the whole file {before} → {after}": "整个文件 {before} → {after}",
    "names read: {n}": "读到的名字：{n}", "{file} imports {source}, which is not there": "{file} 导入 {source}，而它已经不在了",
    "every name read is there": "读到的名字都在", "names are missing": "有名字缺失", "nothing was checked": "没有可检查的",
    "not every name could be decided": "有名字判断不了", "no name missing among those that could be decided": "能判断的名字里没有缺的",
    "The build definitions' compile options differ from the original's": "构建文件里的编译选项和原版不一样",
    "only in the original: {marks}": "只在原版里：{marks}", "only in the delivery: {marks}": "只在交付里：{marks}",
    "Tested only by withholding the built product": "仅凭拿走构建产物验证",
    "their checks need what the preparation built; nothing shows that they notice a wrong result of it": "它们的检查离不开预处理构建出的产物；没有证据表明产物算错时检查会失败",
    "Worker on another machine": "工作进程在另一台机器上", "heartbeat {n} s ago": "心跳在 {n} 秒前", "heartbeat age not known": "心跳时间未知",
    "The machine that serves this page does not run the job's worker. It takes the worker to be alive by the heartbeat the worker writes into the job's state, and shows what that state held when it was read":
      "提供这个页面的机器上没有运行这个作业的工作进程。它凭工作进程写进作业状态里的心跳判断工作进程还在，页面显示的是读取时状态里的内容",
    "Size": "规模", "{tokens} tokens · {percent}% of the original's {baseline}": "{tokens} tokens · 为原版 {baseline} 的 {percent}%", "Behavior checks": "行为检查", "Proposed, not granted: only the owner authorizes it, with nanolize job-authorize":
      "已提出、未授权：只有 owner 能用 nanolize job-authorize 授权",
    "These retained checks still fail on the delivered candidate": "交付的版本上，这些保留的检查仍未通过",
    "… and {n} more in the job's unresolved-failures.json": "……另有 {n} 个，见 job 目录中的 unresolved-failures.json",
    "Starts after Submit.": "点击 Submit 后开始。",
    // stage 03
    "Freezing the original.": "正在冻结原版。",
    "Isolated worktree": "隔离 worktree", "branch {name}": "分支 {name}",
    "New Git worktree at the reviewed commit; the original checkout is never edited": "在审阅时的提交上新建 Git worktree；从不修改原 checkout",
    "Owner prepare checks": "所有者准备检查", "{checks} passed": "{checks}已通过", "{checks} — failed": "{checks} — 失败", "none configured": "未配置",
    "Must pass and must not change original source, frozen inputs or the revision": "必须通过，且不得改动原始源码、冻结输入或版本",
    "Plan unchanged": "规划未变", "Recomputed plan keeps the reviewed manifest hash and source + configuration token inventory": "重新计算的规划保持审阅时的 manifest 哈希和源码 + 配置 token 统计",
    "Execution readiness": "执行就绪", "{covered}/{selected} selected leaves covered · {outputs}": "已覆盖 {covered}/{selected} 个选中叶节点 · {outputs}", " · {n} mixed": " · {n} 项混合检查",
    "Each selected source leaf has a direct check; ≥1 output comparison; mixed checks adapted": "每个选中的源码叶节点都有直接检查；至少 1 项输出比对；混合检查已适配",
    "Every leaf covered by a valid test": "每个叶子节点都要覆盖", "{valid}/{leaves} leaves with a valid test": "{valid}/{leaves} 个叶节点有有效测试",
    "{n} without one": "{n} 个缺少", "{n} exempted": "{n} 个已豁免",
    "Test design": "测试设计", "{tests} accepted for {leaves}": "为 {leaves}接受了 {tests}", "1 leaf": "1 个叶节点", "{n} leaves": "{n} 个叶节点",
    "no test accepted": "没有接受任何测试", "{n} rejected": "{n} 个被拒绝",
    "{n} pinned: passing also with the leaf knocked out": "{n} 个作为 pinned 检查保留：叶节点被敲除后仍然通过",
    "{n} unanswered sessions finished from their files": "{n} 个没有给出回答的会话由接手的会话用它留下的文件完成",
    "{n} refused files not given back to a designer ({cases} tests and scenario functions)": "{n} 个被拒绝的文件没有交回设计者修改（共 {cases} 个测试和场景函数）",
    "{n} scenario functions taken out before the run": "运行前去掉了 {n} 个场景函数",
    "design attempts with nothing to review: {n} ({how})": "没有产出可审查内容的设计尝试：{n} 次（{how}）",
    "ended without a record": "结束时没有留下记录",
    "Designers write tests for the selected leaves without a valid one; a test is accepted when it passes the validity trial on the original and its review":
      "designer 为没有有效测试的选中叶节点编写测试；测试通过在原始代码上的有效性试运行和审查后才会被接受",
    "Retry cleanup": "重试清理", "Resume from the last checkpoint": "从最近的检查点恢复", "Cancel run": "取消运行",
    "Cancel this run? A run cancelled after its contract was sealed can be resumed later from its last checkpoint; one cancelled during its freeze cannot, and starts again as a new job.": "确定取消这次运行？合同封存之后取消的运行可以从最近的检查点恢复；冻结阶段取消的不能恢复，只能重新开一个作业。",
    "Interrupted during the freeze: the job's worker stopped before the contract was sealed. An interrupted freeze cannot be resumed (the job has no checkpoint yet); start a new job.": "冻结阶段被中断：作业的工作进程在合同封存之前停了。中断的冻结不能恢复（作业还没有检查点）；请重新开一个作业。",
    "Valid: public interfaces only, passes and repeats on the original, runs its cases, and, where the leaf owns Python functions to knock out, fails by behavior when they are knocked out":
      "有效：只用公开接口，在原版上通过且重复一致、执行了用例；若该叶节点有可敲除的 Python 函数，敲除后会因行为失败",
    "Original baseline": "原版基线", "{passed} passed · {skipped} retired or not run · {groups}": "{passed} 通过 · {skipped} 已退役或未运行 · {groups}",
    "Every usable retained check passes on the unchanged original; a failed baseline is kept, never recaptured": "每项可用的保留检查都在未改动的原版上通过；失败的基线会被保留，绝不重新采集",
    "Author call {n}: {mode} in the authoring workspace.": "第 {n} 次作者调用：{mode}，在编写工作区中进行。",
    "Author call {n} returned; its files are being integrated.": "第 {n} 次作者调用已返回，正在集成它写出的文件。",
    "Delivering the selected candidate.": "正在交付选定的候选。",
    "Verification bundle": "验证包", "unavailable — not a pass": "不可用 — 不算通过", "Portable copy of the frozen comparisons for CI": "供 CI 使用的冻结比对可移植副本",
    "Frozen seals": "冻结封印", "checkpoint {phase}": "检查点 {phase}", "sha256 of every frozen file; any later change stops the job": "记录每个冻结文件的 sha256；之后任何改动都会终止 job",
    // stage 04
    "working": "工作中",
    "{calls} completed.": "已完成 {calls}。", "Waiting for the contract.": "等待契约。",
    "Budgets": "预算", "≤ {n} author calls": "≤ {n} 次作者调用", "failure-driven (no call cap)": "按失败驱动（不限调用次数）",
    "Draft job": "草稿作业", "first implementation ready": "第一版已写完", "writing the first implementation": "正在写第一版",
    "comparing and repairing the first implementation": "正在对比并修复第一版",
    "In parallel mode the draft job compares and repairs what it wrote until this job seals; nothing it compared is evidence":
      "并行模式下，草稿作业在本作业封存之前对比并修复自己写的内容；它对比出的结果不算证据",
    "A second job writes the first implementation on its own clone while this job freezes the contract; this job imports it after its seal and verifies it itself":
      "另一个作业在自己的仓库副本上写第一版，同时本作业冻结契约；本作业封存之后导入它，并自己验证",
    "Open the draft job's record": "打开草稿作业的记录",
    "≤ {n} optimization rounds": "≤ {n} 轮优化", "runner ≤ {time}": "runner ≤ {time}", "job ≤ {time}": "job ≤ {time}",
    "Repair stops after 3 rounds without fewer failing tests and the best candidate is delivered; optimization has its own allowance; deadlines always apply":
      "连续 3 轮未通过的测试没有减少时停止修复，并交付最好的候选版本；优化另有额度；截止时间始终有效",
    "Author call {n}": "第 {n} 次作者调用", "Author call": "作者调用", "restored without an author": "未调用作者，直接恢复",
    "exit {code}": "退出码 {code}", " (timeout)": "（超时）", "{n} min": "{n} 分钟", "{n} s": "{n} 秒",
    "Frozen inputs unchanged": "冻结输入未变", "The runner may not change the contract, knowledge, feedback or branch": "runner 不得改动契约、知识、反馈或分支",
    "Integrate generated files": "整合生成的文件", "{files} · {kept} kept": "{files} · 保留 {kept}",
    "Original tests, oracles and licences stay verifier-owned; generated tests and symlinks are refused": "原始测试、判定依据和许可证仍归验证方所有；拒绝生成的测试和符号链接",
    "Commit candidate": "提交候选版本", "Completed author calls": "已完成的作者调用", "Repairs": "修复", "Optimizations": "优化",
    "≤ {tokens} tokens": "≤ {tokens} token",
    " · code only {tokens} tokens ({percent}% of original) · {documented}% of public definitions documented":
      " · 只计代码 {tokens} token（原版的 {percent}%）· 公开定义的文档覆盖率 {documented}%",
    "Saved candidate": "已保存的候选版本", "round {n} · {tokens} tokens": "第 {n} 轮 · {tokens} token",
    "≤ {n} performance repairs": "≤ {n} 次性能修复", "Performance repairs": "性能修复",
    // stage 05
    "Verifying the candidate.": "正在验证候选版本。", "Round {n}: {decision} ({reason}).": "第 {n} 轮：{decision}（{reason}）。",
    "Owner candidate checks": "所有者候选检查", "Smoke checks on the committed candidate; may not change source, tests or HEAD": "在已提交的候选版本上做冒烟检查；不得改动源码、测试或 HEAD",
    "Targeted screen": "定向筛查", "the full suite ran directly": "直接运行了完整套件",
    "Failed checks, their dependency neighbours and global checks first; a pass is never acceptance": "先跑失败的检查、其依赖邻居和全局检查；通过不等于验收",
    "{n} passed": "{n} 通过", "{n} failed": "{n} 失败", "{n} unverified": "{n} 未验证", "{n} retired": "{n} 已退役",
    "record too large ({bytes} bytes)": "记录过大（{bytes} 字节）",
    "Full retained suite": "完整保留套件", "Every retained check re-runs on this commit against the frozen original; unrun is a gap, never an inherited pass": "每项保留检查都在此提交上对照冻结原版重新运行；未运行即缺口，绝不沿用以前的通过",
    "Fresh installation": "全新安装", "not configured": "未配置", "{passed}/{total} steps · {status}": "{passed}/{total} 步 · {status}",
    "New venv with explicit build, install and smoke steps; failure blocks publication": "新建 venv，执行明确的构建、安装和冒烟步骤；失败会阻止发布",
    "Behavior acceptance": "行为验收", "accepted": "已验收", "{failed} · {n} unverified": "{failed} · {n} 项未验证",
    "All retained checks pass and delivery checks pass; gaps are never counted as passes": "所有保留检查和交付检查都通过；缺口绝不算作通过",
    "Token target (advisory)": "token 目标（仅供参考）", "{tokens} tokens · {percent}% of original · target {target}%": "{tokens} token · 原版的 {percent}% · 目标 {target}%",
    "Reported separately; a miss never drops features or stops repairs": "单独报告；未达标绝不会删减功能或停止修复",
    "Next action": "下一步", "Priority: restore › repair behavior › repair delivery › simplify › finish": "优先级：恢复 › 修复行为 › 修复交付 › 精简 › 结束",
    "Failing capabilities": "失败的能力",
    // performance acceptance (stages 05 and 06): only a job whose owner turned it on shows any of these
    "Performance against the original": "与原版的性能对比", "Performance": "性能",
    "{passed} of {criteria} benchmarks within the allowed difference": "{criteria} 个基准中 {passed} 个在允许的差距之内",
    "{n} slower": "{n} 个变慢", "{n} slower (the slowest by {percent}%)": "{n} 个变慢（最慢的慢了 {percent}%）",
    "{n} raised an error": "{n} 个运行出错", "{n} timed out": "{n} 个超时", "{n} inconclusive": "{n} 个无定论",
    "{n} with a widened allowance": "{n} 个放宽了允许的差距",
    "on a compute node": "在计算节点上测量", "where the job runs": "在 job 运行的机器上测量", "in the job's process": "在 job 自己的进程里测量",
    "no benchmark became a criterion": "没有基准成为验收标准", "not measured": "未测量",
    "{n} judged by processor time: on that machine the seconds of equal code varied more than the tolerance, and for those a candidate is not held to the time it waits (a sleep, a lock, the network, a child process)":
      "{n} 个按处理器时间判定：那台机器上同样的代码所用的秒数波动超过了容差，对这些基准不追究候选版本等待的时间（sleep、锁、网络、子进程）",
    "Original and candidate run the frozen benchmarks in turns in one batch on one machine; a benchmark fails when the candidate is more than {percent}% slower, or more where two runs of the original differed by more":
      "原版和候选版本在同一台机器的同一批里轮流运行冻结的基准；候选版本慢了超过 {percent}% 时该基准不通过，原版自己两次运行相差更大时，允许的差距相应放宽",
    "Priority: restore › repair behavior › repair delivery › repair performance › simplify › finish":
      "优先级：恢复 › 修复行为 › 修复交付 › 修复性能 › 精简 › 结束",
    // a job measures what the project itself declares: its claims, and a project that declares none
    "the project declares no performance, so none was held": "项目没有声明任何性能，所以没有需要保持的性能",
    "The job measures the performance the project itself declares, and this project declares none: no benchmark is designed and no candidate is measured, which is neither a pass nor a gap":
      "job 只测量项目自己声明的性能，而这个项目没有声明任何性能：不设计基准，也不测量候选版本；这既不算通过，也不算缺口",
    "{measured} of {claims} performance claims of the project measured on the delivered code": "项目的 {claims} 条性能声明中，有 {measured} 条在交付的代码上做了测量",
    "{n} of them on a GPU": "其中 {n} 条用了 GPU", "{n} of them deciding nothing": "其中 {n} 条不作判定",
    "{n} with a frozen benchmark not measured on the delivered code": "{n} 条有冻结的基准，但没有在交付的代码上测量",
    "{n} with no benchmark": "{n} 条没有基准",
    "{frozen} of {claims} performance claims of the project with a frozen benchmark, {none} with none":
      "项目的 {claims} 条性能声明中，{frozen} 条有冻结的基准，{none} 条没有",
    "benchmark frozen on {device} (timed on the original when the contract was frozen)": "已冻结 {device} 基准（冻结契约时在原版上计时）",
    "the delivered code was not measured against it": "交付的代码没有对照它测量",
    "the delivered code was not measured against it: {reason}": "交付的代码没有对照它测量：{reason}",
    "no GPU could be had": "当时没有可用的 GPU",
    // the project's own benchmark commands (command claims): their lines, and why one is not measured or no criterion
    "behavior not fully verified: only the project's own benchmark commands were measured": "行为未完全验证：只测量了项目自己的测速命令",
    "{n} of the project's own benchmark commands": "项目自己的测速命令 {n} 条",
    "higher is better": "越大越好", "lower is better": "越小越好", "worse than allowed": "比允许的更差",
    "original {original}, candidate {candidate}": "原版 {original}，候选版本 {candidate}",
    "{percent}% worse (allowed {allowed}%)": "差了 {percent}%（允许 {allowed}%）", "{percent}% better": "好了 {percent}%",
    "the original's repeats differ by {spread}% (a criterion may by {allowed}%)": "原版几次结果相差 {spread}%（作为标准最多允许 {allowed}%）",
    "original {original} when the contract was frozen": "冻结契约时原版为 {original}",
    "no criterion": "不是验收标准", "no criterion: {reason}": "不是验收标准：{reason}", ": {reason}": "：{reason}",
    "its repeats on the original differ by more than is allowed for a criterion": "原版几次结果的波动超过了作为标准允许的幅度，不够稳定",
    "the command's output does not hold the number": "命令的输出里找不到这个数",
    "the command printed more than is read, so no number is taken from its output": "命令的输出超过了读取的上限，不从被截断的输出里取数",
    "the figure is not a positive number": "取到的数不是正数",
    "the command fails on the original": "命令在原版上运行失败",
    "one run of the command exceeds its time limit on the original": "命令在原版上跑一次就超过了时限",
    "the command could not be started": "命令无法启动",
    "a file of the benchmark is not in the original": "测速脚本的某个文件不在原版里",
    "the command runs on GPUs and none could be had": "命令要在 GPU 上运行，而当时没有可用的 GPU",
    "the command could not be run on the original": "命令没能在原版上运行",
    "the time ran out before the command was measured": "时间在测到这条命令之前用完了",
    "a tree could not be exported to run the command": "有一棵代码树无法导出，命令没能运行",
    "the tree holds a link that leads out of it": "代码树里有一个指向树外的链接",
    "the command was never run on the original": "命令从未在原版上运行过",
    "the command's program does not build on the original": "命令要运行的程序在原版上构建不出来",
    "the command is built by the job's preparation recipes, and the job has none": "命令声明用任务的准备步骤来构建，而任务没有配置准备步骤",
    "the command's program did not build on the candidate": "命令要运行的程序在候选版本上没有构建成功",
    "a run of the command was ended for a limit of processes, of memory or of time": "命令的一次运行因为超过进程数、内存或时间的上限被结束",
    "the command's program did not build on the original in this comparison": "这次比较中命令要运行的程序在原版上没有构建成功",
    "the command failed on the candidate": "命令在候选版本上运行失败",
    "the command failed on the original in this comparison": "这次比较中命令在原版上运行失败",
    "the original's repeats differed by more than allowed in this comparison": "这次比较中原版几次结果的波动超过了允许的幅度",
    "the job's time ran out before it was measured": "任务的时间在测到它之前用完了",
    "a tree could not be exported to measure it": "有一棵代码树无法导出，没能测量",
    "GPU measurements on {models}": "GPU 上的测量使用 {models}",
    "benchmarks written in {languages}": "基准所用语言：{languages}", "benchmark in {language}": "基准用 {language} 编写",
    "Python": "Python", "JavaScript or TypeScript": "JavaScript 或 TypeScript", "C or C++": "C 或 C++", "Rust": "Rust", "Go": "Go",
    "measured on {device} with {gpus}": "在 {device} 上测量，用了 {gpus}", " (the project names {n})": "（项目自己说的是 {n} 个）",
    "within the allowed difference": "在允许的差距之内", "slower than allowed": "比允许的更慢", "raised an error": "运行出错",
    "timed out": "超时", "decides nothing": "不作判定", "decides nothing: {reason}": "不作判定：{reason}",
    "not measured: {reason}": "未测量：{reason}",
    // a claim's way, where its row says one: by a designed benchmark, by a command of the project, or not at all
    // (owed nothing where the plan said so before the job was submitted, else one the delivery owes)
    "measured by a designed benchmark on {device} with {gpus}": "由专门设计的基准在 {device} 上测量，用了 {gpus}",
    "measured by the project's command {command} on {device} with {gpus}": "由项目自己的测速命令 {command} 在 {device} 上测量，用了 {gpus}",
    "designed benchmark frozen on {device} (timed on the original when the contract was frozen)": "已冻结专门设计的 {device} 基准（冻结契约时在原版上计时）",
    "the project's command {command} frozen on {device} (timed on the original when the contract was frozen)":
      "已冻结项目自己的测速命令 {command} 的 {device} 基准（冻结契约时在原版上计时）",
    "not measured, said before the job was submitted": "未测量，提交 job 之前就已说明",
    "not measured, though it was to be measured": "未测量，而它本该测量",
    "not measured, though it was to be measured by a designed benchmark": "未测量，而它本该由专门设计的基准来测量",
    "not measured, though it was to be measured by the project's command {command}": "未测量，而它本该由项目自己的测速命令 {command} 来测量",
    "its capability is not a selected leaf of this job": "它的能力不是这个 job 选中的叶节点",
    "its capability is internal and reached only through others": "它的能力是内部能力，只能经由其他能力到达",
    "the owner exempted its capability from tests": "owner 豁免了它的能力，不为其设计测试",
    "its capability has no Python source file of its own": "它的能力没有自己独有的 Python 源文件",
    "the command claim it names was not measured on the original": "它指向的命令声明没能在原版上测量",
    "no number of the command claim it names is a criterion": "它指向的命令声明没有一个数字成为验收标准",
    "the job keeps the code of its capability as the original has it": "这个 job 把它的能力的代码按原版原样保留",
    "its capability only groups others and names no leaf that does the work": "它的能力只是其他能力的分组，没有指明做这项工作的叶节点",
    "the capability it names is not the one its own source reaches": "它指明的能力，不是它自己的源文件所涉及的能力",
    "no benchmark is designed for the language of its capability": "它的能力所用的语言没有可设计的基准",
    "its capability has no source file of its own": "它的能力没有自己独有的源文件",
    "the manifest names no build shell for the language of its capability": "清单没有为它的能力所用的语言指明构建外壳",
    "its capability owns nothing that is compiled alone": "它的能力没有可以单独编译的文件",
    "the project does not build with the source of its capability slowed": "把它的能力自己的源文件放慢以后，项目构建不出来",
    "its benchmark passed a limit of processes or of memory on the original": "它的基准在原版上运行时超出了进程数或内存的限制",
    "the job has no vitest or Jest command to run a benchmark of its capability": "任务没有可用来运行它的能力的基准的 vitest 或 Jest 命令",
    "the original could not be built to measure it": "原版构建不出来，无法测量它",
    "it runs on a GPU and none could be had": "它要在 GPU 上运行，而当时没有可用的 GPU",
    "the designer wrote no benchmark for it": "测试设计者没有为它写基准",
    "no benchmark file of it was accepted": "它的基准文件没有一个被接受",
    "the job already had as many benchmarks as its owner allows": "job 的基准数量已达到 owner 允许的上限",
    "the design of its benchmark did not run to its end": "它的基准设计没有跑完",
    "its benchmark could not be timed on the original": "它的基准没能在原版上计时",
    "its benchmark raises an error on the original": "它的基准在原版上运行出错",
    "its benchmark takes too long on the original": "它的基准在原版上耗时过长",
    "the benchmark runner did not run its benchmark": "基准运行器没有运行它的基准",
    "its capability has no function that can be made slower": "它的能力没有可以人为放慢的函数",
    "its benchmark raises an error once its capability is made slower": "它的能力被放慢后，基准运行出错",
    "its benchmark did not end in time once its capability was made slower": "它的能力被放慢后，基准没有在时限内结束",
    "its benchmark failed on the original in one of the runs": "它的基准有一次在原版上运行失败",
    "its benchmark changed files of the project that other runs read": "它的基准改动了其他运行要读取的项目文件",
    "its benchmark did not import the project from the tree under test": "它的基准没有从被测的代码树导入项目",
    "the time for the design ran out before it was measured": "还没测到它，设计步骤的时间就用完了",
    "the original could not be exported to measure it": "无法导出原版来测量它",
    "the original holds a link that leads out of its tree": "原版里有一个指向代码树之外的链接",
    "the original could not be exported as it was frozen": "无法按冻结时的样子导出原版",
    "a source file of its capability is a link": "它的能力有一个源文件是链接",
    "its benchmark did not get slower when its capability was made slower": "它的能力被放慢后，基准并没有随之变慢",
    "its benchmark made no call into the source files of its capability": "它的基准一次也没有调用到它的能力自己的源文件里的函数",
    "two runs of the original differed too much on its benchmark": "原版自己两次运行它的基准，结果相差太大",
    // stage 06
    "Runs when the job finishes.": "job 结束时运行。", "Behavior checks passed": "行为检查通过", "Original baseline ready": "原版基线就绪",
    "Obligation ledger complete": "义务台账完整", "Installation passed": "安装通过",
    "Outcome: {label}": "结果：{label}", "Succeeded only when every criterion below holds; otherwise completed with gaps or failed": "只有下列条件全部满足才算成功；否则为完成但有缺口或失败",
    "Left-out original tests verified": "被剔除的原版测试已验证",
    "Performance preserved": "性能已保持", "Performance measured": "性能已测量",
    // stage 06: what the job's own agents said and no check established (the result's unknowns and reviews)
    "No question left blocked": "没有标为 blocked 而未了结的问题", "Questions nobody settled": "没有了结的问题",
    "{n} blocked": "{n} 条 blocked", "{n} open": "{n} 条 open",
    "Recorded by the controller and settled by nobody: a blocked question keeps the delivery at completed with gaps until the controller records it as resolved or dropped; an open one is a note and changes no status":
      "controller 记下、没有人了结的问题：blocked 的问题让交付停在“完成但有缺口”，直到 controller 把它记为 resolved 或 dropped；open 的问题只是备注，不改变任何状态",
    "blocked by: {why}": "阻塞原因：{why}", "capabilities {ids}": "涉及的能力 {ids}",
    "Reviewers' reports": "审查报告", "{findings} in {reports} · {delivered} of them about the delivered code":
      "{reports}共 {findings} · 其中 {delivered} 条针对交付的代码",
    "A reviewer's findings are its own words, which no check established: they change no status, and the reports are the owner's to read (nanolize job-state JOB --artifact ID). A finding that was neither repaired nor dismissed holds the delivery only as the blocked question the controller recorded for it":
      "审查结论是审查者自己的话，没有任何检查验证过：它们不改变任何状态，报告由 owner 自己查看（nanolize job-state JOB --artifact ID）。没有修、也没有驳回的结论，只有在 controller 为它记了一条 blocked 的问题时才会拦住交付",
    "about the delivered code ({id})": "针对交付的代码（{id}）",
    "about the drafts of {id}, not the delivered code": "针对 {id} 的草稿，不是交付的代码",
    "about drafts no candidate was saved from": "针对没有存成候选版本的草稿",
    "which drafts it read cannot be told": "无法确定它读的是哪份草稿",
    "{used}/{max} performance repairs used": "已用 {used}/{max} 次性能修复",
    "optimizations undone because they slowed the candidate: {n}": "因为让候选版本变慢而被撤销的优化：{n} 次",
    "The delivered candidate was measured against the original on the frozen benchmarks; one that keeps the behavior and is slower than the owner allows is delivered with that said, as a gap and never as a failure":
      "交付的候选版本在冻结的基准上与原版做了对比；行为保持住、但比 owner 允许的更慢的候选版本照样交付并如实说明，算作缺口，绝不算失败",
    // a delivery that owed no measurement: every claim is one the plan left unmeasured before the job was submitted
    "none of the project's performance claims was to be measured against the delivered code": "项目的性能声明没有一条需要在交付的代码上测量",
    "none of the project's performance claims was to be measured against this candidate": "项目的性能声明没有一条需要在这个候选版本上测量",
    "Something the project declares was to be measured against the delivered code and was not, or its measurement decided nothing: the candidate is delivered with that said, as a gap and never as a failure":
      "项目声明的性能中有本该在交付的代码上测量的内容，却没有测量，或者测量没能得出结论：候选版本照样交付并如实说明，算作缺口，绝不算失败",
    "Each claim is one the plan said before the job was submitted would not be measured, because nothing of it is to be measured in this job or the job has no way to measure it: nothing was owed a measurement, which is neither a pass nor a gap, and the page claims nothing about performance":
      "每条声明都是提交 job 之前计划就已说明不会测量的：要么它在这个 job 里没有需要测量的内容，要么 job 没有办法测量它；没有哪一条欠一次测量，这既不算通过，也不算缺口，本页面也不对性能作任何断言",
    "Original tests left out at conversion": "转换时被剔除的原版测试",
    "{tests} tests · {kept} criteria again · {migrated} migrated · {excluded} excluded · {unverified} unverified":
      "{tests} 个测试 · {kept} 个重新成为验收标准 · {migrated} 个已迁移 · {excluded} 个已排除 · {unverified} 个未验证",
    "A left-out test counts again when a recovered or a designed test stands for it; one nothing stands for stays unverified and the job ends with gaps":
      "有找回的测试或补写的测试顶替时，被剔除的测试重新计入；没有顶替的保持未验证，job 以有缺口结束",
    
    
    "No test was replayed": "没有回放任何测试",
    "Replay of the left-out tests": "被剔除测试的回放",
    "{passed} of {tests} public tests that pass on the original pass on the delivered code · {coupled} tests of private structure not judged":
      "原版上通过的 {tests} 个公开测试中，{passed} 个在交付代码上通过 · {coupled} 个依赖内部结构的测试不作判断",
    "No public test left acceptance · {coupled} tests of private structure replayed, not judged":
      "没有公开测试离开验收 · 回放了 {coupled} 个依赖内部结构的测试，不作判断",
    "Run on the delivered code once the delivery is decided; a measure, it changes no status and reaches no agent":
      "交付决定之后在交付代码上运行；只是度量，不改变状态，也不给任何 agent",
    "Assertion values given to repairs": "给修复调用的断言取值",
    "{cases} failing cases in {calls} author calls": "{calls} 次作者调用中给出 {cases} 个失败用例",
    "Report site": "报告站点", "Graph-first read-only report bound to this candidate and its evidence": "绑定此候选版本及其证据的图优先只读报告",
    "Source branch publication": "源码分支发布", "Pushed only when succeeded and a publish remote is configured; never merged": "仅在成功且配置了发布远端时推送；绝不合并",
    "Open the published result": "打开已发布的结果",
    // timeline, rounds and page chrome
    "{title}: {status}": "{title}：{status}", "restored": "已恢复", "running": "运行中", "screen: {suite}": "筛查：{suite}",
    "{project} · nanolize run": "{project} · nanolize 运行进度", "nanolize run": "nanolize 运行进度", "Stage": "阶段",

    "Back to current stage →": "返回当前阶段 →", "GATE": "关卡", "DECISION": "决策",
    "Round": "轮次", "Mode": "模式", "Author": "作者", "Retained checks": "保留检查", "Install": "安装", "Decision": "决策", "Rounds": "各轮记录",
    "Final": "最终状态",
    "Connection lost · retrying": "连接中断 · 正在重试", "Live · updated {s}s ago": "实时 · {s} 秒前更新",
    "The dashboard service is not responding. The run itself is unaffected.": "进度页服务没有响应。运行本身不受影响。",
    "This page's service was started again. Open the link nanolize gave for this run once more. The run itself is unaffected.": "这个页面的服务重新启动过。请再打开一次 nanolize 为这次运行给出的链接。运行本身不受影响。",
  };
  // Status words recorded by the job or the agent; other values are shown exactly as recorded.
  const ENUM_WORDS = {passed: "通过", failed: "失败", regressed: "退化", carried: "按原样保留",
    unverified: "未验证", inconclusive: "无定论", unavailable: "不可用", not_run: "未运行", ready: "就绪",
    budget_exhausted: "预算耗尽", disabled: "已关闭", not_configured: "未配置", generated: "已生成", published: "已发布",
    not_requested: "未请求", done: "完成", active: "进行中", pending: "等待", exported: "已导出", frozen: "已冻结", stopped: "已停止",
    // operation receipts and delivery-check runs of the run ledger
    ok: "完成", blocked: "被阻止", invalid: "无效", skipped: "已跳过", not_triggered: "未触发", error: "出错",
    cancelled: "已取消", interrupted: "已中断",
    running: "运行中", partial: "未全部运行",
    // how a parallel group's author session ended (its request's status)
    completed: "已完成", rejected: "被拒绝",
    // how a test designer's attempt ended (designed-tests.json)
    timeout: "超时", invalid_result: "回答无效", output_limit: "输出超出上限", design_deadline: "设计时间已到",
    knockout_breaks_import: "敲除后无法导入", other: "其他",
    // how a step of the flow ended (run_flow.GOOD, BAD and WARN), and how a job did: the flow says them in these words
    // (not "succeeded": what a delivery requires is named by its word, `require succeeded`, and the flow has its own)
    created: "已创建", checks_passed: "检查通过", saved: "已保存", selected: "已选定", accepted: "已验收",
    prepared: "已准备", reused: "已复用", written: "已写入", delivered: "已交付", applied: "已采纳", imported: "已导入",
    refused: "被拒收", unusable: "不可用", completed_with_gaps: "完成但有缺口", delivered_with_failures: "带着失败交付",
    usage_unknown: "用量未知", requested: "已请求", not_found: "未找到", incomplete: "不完整", not_evaluated: "未评估",
    no_criteria: "没有判据", draft_ready: "草稿已就绪", paused: "已暂停", queued: "排队中",
    // why a cap holds a delivery at completed with gaps (job_tools.acceptance): a real run's Chinese page said
    // "行为义务不完整 — no valid test — keras, tk"
    no_valid_test: "没有有效测试", no_case_on_original: "在原版上没有执行任何用例", no_criterion: "没有判定标准",
    unstable_observations: "观测结果不稳定"};
  for (const [key, value] of Object.entries(ENUM_WORDS)) ZH[key] = value;
  // Counted nouns; Chinese uses a measure word and no plural.
  const ZH_NOUNS = {"check": "{n} 项检查", "group": "{n} 组", "output comparison": "{n} 项输出比对",
    "verifier-owned file": "{n} 个验证方所有的文件", "author call": "{n} 次作者调用",
    "file": "{n} 个文件", "verifier file": "{n} 个验证方文件", "failed check": "{n} 项失败检查", "test": "{n} 个测试",
    "candidate defect": "{n} 个候选版本缺陷", "failure": "{n} 项失败", "layer": "{n} 层", "scope": "{n} 个范围", "version": "{n} 个版本",
    "finding": "{n} 条结论", "report": "{n} 份报告", "retained check": "{n} 项保留检查", "case": "{n} 个用例", "recipe": "{n} 个准备步骤",
    "GPU": "{n} 个 GPU"};
  let locale = "en";
  function setLocale(value) { locale = LOCALES.includes(value) ? value : "en"; return locale; }
  function T(template, values) {
    const chosen = locale === "zh-CN" && Object.hasOwn(ZH, template) ? ZH[template] : template;
    return values ? chosen.replace(/\{(\w+)\}/g, (slot, key) => Object.hasOwn(values, key) ? String(values[key]) : slot) : chosen;
  }

  /* The stage model is computed once on the server (run_dashboard.stage_model): the stages, per-stage states,
     the stage shown by default (`current`), each event's stage, author calls and loop counts.
     The page adds the view's own job fields and which stages can be opened. */
  function model(view) {
    const job = view.job, flow = view.flow;
    let states = view.model.states, current = view.model.current;
    if (flow && flow.stages) {
      // The flow knows where a job is from the tools it ran (run_flow), also where no event says so:
      // its stage states and its focus are what the page shows, the stage model's are the fallback.
      const byId = new Map(flow.stages.map(stage => [stage.id, stage.state]));
      states = view.model.stages.map((stage, index) => byId.get(stage.id) || states[index]);
      const at = view.model.stages.findIndex(stage => stage.id === (flow.focus || {}).stage);
      if (job && !view.model.terminal && at >= 0) current = at;
    }
    return {...view.model, states, current, job, status: job ? job.status : null, result: (job && job.result) || {},
      events: job ? job.events : [], reached: states.map(state => REACHED.has(state))};
  }

  function overall(view, m) {
    if (m.job) {
      const cls = ["succeeded", "draft_ready"].includes(m.status) ? "done" : ["completed_with_gaps", "delivered_with_failures"].includes(m.status) ? "gap"
        : ["failed", "cancelled"].includes(m.status) ? "failed" : m.status === "paused" ? "paused" : "active";
      const note = cls === "gap" ? endNote(view) : null;
      return {label: JOB_STATUS[m.status] ? T(JOB_STATUS[m.status]) : m.status, cls, ...(note && note.quiet ? {quiet: true} : {})};
    }
    if (m.states[0] === "failed" || m.states[1] === "failed") return {label: T("Needs attention"), cls: "failed"};
    // An unattended run waits for nobody's Submit: its host agent submits the scope its owner's options name.
    if (m.states[1] === "active") return {label: view.review && view.review.unattended ? T("Submitting the scope") : T("Waiting for Submit"), cls: "active"};
    if (m.states[0] === "active") return {label: T("Discovering"), cls: "active"};
    return {label: T("Preparing"), cls: ""};
  }

  /* ------------------------------ stage flows ------------------------------
     Records arrive already projected and bounded by run_dashboard; missing fields default here. */
  const item = (kind, label, status, extra = {}) => ({kind, label, status, ...extra});
  // The scope check as stage 02 shows it (run_dashboard._scope_record: classes and counts, the switch, what
  // the submission did with it). ``submitted``: it is the job's, of the selection that was sent; otherwise
  // the review's, of the selection it opened with. A class that holds a submission back under a review that
  // blocks comes first in the value; each class that asks something of the owner is a line below (re-exports
  // and hints are left to the review page: a hint is for information, and what a re-exported module runs
  // when it is imported is counted in the line of the imports that run code, where the check read an index).
  // The uses that count are the pairs with a use that is not guarded (``pairs``, with their ``sites``): what
  // a submission can be refused for. The pairs whose every use is guarded (``guarded_pairs``: the import
  // stands under TYPE_CHECKING or in a try that catches the failed import) are a line of their own, never
  // a gap and never part of the value; a record older than that count has none, and a count that is no
  // whole number above none is no line.
  function scopeCheckItem(check, submitted) {
    const asks = check.mode === "block"
      ? T("What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; this review holds a submission back for it until a written reason is given")
      : check.mode === "report"
        ? T("What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; this review only reports it and refuses no submission")
        : T("What the kept part of the selection still asks of what it leaves out, from the import table and the structure index; a review that blocks holds a submission back until a written reason is given");
    if (check.status !== "checked" || check.decision === "unavailable")
      return item("gate", T("Scope check"), "unknown", {value: T("could not be made"), rule: asks});
    // What a check that was made cannot say, whatever it found: necessary, not sufficient.
    const rule = asks + T("; the check reads imports and references only, so a selection that passes it can still fail when the job freezes its contract");
    // A count is a number of the record; anything else counts as none.
    const classes = check.classes && typeof check.classes === "object" ? check.classes : {};
    const n = (name, key) => { const value = classes[name] && typeof classes[name] === "object" ? classes[name][key] : 0; return typeof value === "number" && Number.isFinite(value) ? value : 0; };
    const unbound = Boolean(classes.bind_missing && typeof classes.bind_missing === "object" && classes.bind_missing.holds === true);
    const uses = n("kept_uses_removed", "pairs");
    const held = [uses ? T("uses of left-out files by kept files: {n}", {n: uses}) : "", unbound ? T("manifest not bound to the index") : ""].filter(Boolean);
    const found = held.length ? held.join(" · ") : T("nothing holds against this selection");
    const line = (label, bad) => ({label, status: bad ? "gap" : "done"});
    const criteria = [line(T("Pairs of a kept file and a left-out file it uses: {n}, in {places} places", {n: uses, places: n("kept_uses_removed", "sites")}), uses)];
    const guarded = whole(classes.kept_uses_removed && typeof classes.kept_uses_removed === "object" ? classes.kept_uses_removed.guarded_pairs : 0);
    if (guarded) criteria.push({label: T("Pairs besides these whose every use goes through an import the kept code is written to do without (under TYPE_CHECKING, or in a try that catches the failed import), for which no submission is held back: {n}", {n: guarded}), status: "skipped"});
    const informed = [
      [n("init_imports_removed_module", "imports"), value => T("Whole-module imports of left-out modules in an __init__.py: {n}", {n: value})],
      [n("runs_at_import", "imports"), value => T("Imports that run code when imported: {n}, {calls} calls", {n: value, calls: n("runs_at_import", "calls")})],
      [n("undeclared_dependencies", "pairs"), value => T("Undeclared dependencies among kept capabilities: {n}", {n: value})],
      [n("interface_gaps", "symbols"), value => T("Symbols outside the declared interface: {n}", {n: value})],
      [n("unreachable_resources", "files"), value => T("Files no route brings into a candidate: {n}, {named} named by kept code or tests", {n: value, named: n("unreachable_resources", "named")})]];
    for (const [value, words] of informed) if (value) criteria.push(line(words(value), true));
    // The record says whether a binding is missing, not whether there is one: a manifest that needs none
    // (no index, no checks) is not said to be bound.
    if (unbound) criteria.push(line(T("The manifest could be bound to the structure index and is not"), true));
    const without = check.without_index && typeof check.without_index === "object" && Array.isArray(check.without_index.missing) ? check.without_index.missing.length : 0;
    if (check.index !== "read") criteria.push(line(T("Made without a structure index: {n} classes not checked", {n: without}), true));
    if (check.decision === "reported") criteria.push(line(T("Reported only: the job started as selected"), true));
    if (check.decision === "waived") criteria.push(line(T("Started with a written reason, which is kept with the job"), true));
    return item("gate", T("Scope check"), held.length || check.index !== "read" ? "gap" : "done",
      {value: submitted ? found : T("opening selection: {found}", {found}), rule, criteria});
  }
  /* A job's scope baseline (run_dashboard._scope_baseline_shown: the original without what the selection
     removes, with the retained checks run in it): how it stands, its counts and the capability ids. The files,
     lines and names are the job's own record's. A value is read by its name and type: a count that is no
     whole number counts as none, a list that is none as empty. */
  const whole = value => typeof value === "number" && Number.isInteger(value) && value > 0 ? value : 0;
  function scopeBaseline(value) {
    const found = value && typeof value === "object" && !Array.isArray(value) ? value : null;
    if (!found) return null;
    const ids = (list, total) => {
      const names = (Array.isArray(list) ? list : []).filter(name => typeof name === "string" && name);
      return {names, more: Math.max(0, whole(total) - names.length)};
    };
    const run = found.run && typeof found.run === "object" && !Array.isArray(found.run) ? found.run : null;
    const tree = found.tree && typeof found.tree === "object" && !Array.isArray(found.tree) ? found.tree : {};
    const states = ["passed", "failed", "undecided", "unavailable", "not_prepared"];
    const state = status => states.includes(status) ? status : null;
    const checks = whole(found.checks), attributed = Math.min(whole(found.attributed), checks);
    // A delivery's result holds whole counts (scope_baseline.counts), and the job's record is counted whole
    // (run_dashboard._scope_baseline_record). ``*_or_more`` is said only of an older result, of a delivery
    // made before results were reduced to counts: its lists were cut at
    // twenty, so such a list is counted as far as it goes; how many of the places fail at import is then not
    // known, and not said.
    const violationsOrMore = found.violations_or_more === true;
    return {status: state(found.status), checks, attributed, unattributed: checks - attributed, cases: whole(found.cases_lost),
      blocking: whole(found.blocking), blockingOrMore: found.blocking_or_more === true, unread: whole(found.unread),
      violations: whole(found.violations), violationsOrMore,
      atImport: violationsOrMore ? null : Math.min(whole(found.violations_at_import), whole(found.violations)),
      removed: ids(found.removed_capabilities, found.removed_capabilities_total),
      used: ids(found.violation_capabilities, found.violation_capabilities_total),
      tree: Object.fromEntries(["removed_source", "removed_resources", "files_changed", "statements_removed", "statements_shortened"]
        .map(key => [key, whole(tree[key])])),
      run: run && {status: state(run.status), batch: ["original", "designed"].includes(run.batch) ? run.batch : null,
        reason: typeof run.reason === "string" ? run.reason : "",
        // What failed in the tree and was not confirmed: once and not the same way in the second run there, once
        // with no verdict of that second run, twice and not by the run on the unchanged original. Then the
        // checks that gave no verdict in the tree at all.
        notRepeated: whole(run.not_repeated), noSecondVerdict: whole(run.no_second_verdict), notTheScopes: whole(run.not_the_scopes),
        undecided: whole(run.undecided), recipesNotPassed: whole(run.recipes_not_passed),
        stopped: run.stopped === true}};
  }
  // Why a run of the scope baseline ended without a result (the reason codes of job_tools.freeze), in words; ""
  // for a code this page does not know.
  function scopeRunReason(reason) {
    const words = {step_raised: T("an error in the step itself"), verifier_files_unknown: T("the verifier's own files could not be told"),
      tree_not_built: T("the tree could not be built"), recipes_not_passed: T("a preparation recipe did not pass there"),
      recipe_changed_the_tree: T("a preparation recipe changed the tree's files"),
      check_node_unavailable: T("the compute node for its checks could not be used"),
      original_changed: T("the original was not as it was afterwards")};
    return Object.hasOwn(words, reason) ? words[reason] : "";
  }
  // Capability ids as a line names them: those it has, and how many more.
  const idsText = found => found.names.join(", ") + (found.more ? " " + T("+{n} more", {n: found.more}) : "");
  const orMore = (n, more) => more ? T("{n} or more", {n}) : String(n);
  // Whether the scope baseline found anything its owner has to know of: a check that fails in the tree, a kept
  // file that cannot be imported or read there, or a place in kept code that uses a removed name.
  const scopeFound = found => Boolean(found.checks || found.blocking || found.unread || found.violations);
  // The places in kept code that use a removed name, as both stages say them.
  const scopeViolations = found => (found.violationsOrMore
    ? T("Places in kept code that use a name of a removed capability: {n}", {n: orMore(found.violations, true)})
    : T("Places in kept code that use a name of a removed capability: {n}; failing as soon as their module is imported: {failing}", {n: found.violations, failing: found.atImport}))
    + (found.used.names.length ? " (" + idsText(found.used) + ")" : "");
  /* Stage 03: the scope baseline of the freeze. Done when its checks ran, nothing was found and none was left
     undecided; a gap for a finding, for checks that failed in the newest run's tree and were not confirmed,
     and for checks that gave no verdict there beside others that passed; unknown while the newest run says
     nothing of any check (it could not be made, its tree could not be prepared, no check gave a verdict in it)
     and nothing is on record from an earlier one. The counts of checks and files are the record's, of every
     run; what is said of the newest run names it.

     A run is undecided (job_tools.freeze._scope_baseline) where no check failed for the scope and it left
     something open: a check that failed in the tree was not confirmed (by its second run there, or by the run
     on the unchanged original), or checks gave no verdict in the tree and none passed there. Only the last,
     with nothing that failed, is "no check gave a verdict": the run's counts tell the two apart, and a run
     that counts neither is said to have ended without a result and nothing more. */
  function scopeBaselineItem(value) {
    const found = scopeBaseline(value);
    if (!found) return null;
    const line = (label, status) => ({label, status});
    const run = found.run, unsound = found.blocking || found.unread;
    // Of the newest run: the checks that failed in the tree and were not confirmed; whether it is undecided
    // because no check gave a verdict there; and the checks it left open in either way.
    const open = run ? run.notRepeated + run.noSecondVerdict + run.notTheScopes : 0;
    const silent = Boolean(run && run.status === "undecided" && !open && run.undecided);
    const loose = run ? open + run.undecided : 0;
    const headline = found.attributed ? T("retained checks that fail without what the selection removes: {n}", {n: found.attributed})
      : found.checks ? T("checks that fail there, attributed to nothing: {n}", {n: found.checks})
      : unsound ? T("kept files that cannot be imported or read in the tree: {n}", {n: orMore(found.blocking + found.unread, found.blockingOrMore)})
      : found.status === "passed" ? (found.violations ? T("no retained check fails there; kept code uses removed names")
        // A run that passed left open only checks that gave no verdict in the tree, of which nothing is known. One
        // that also counts a check it did not confirm is of a record that called such a run passed.
        : loose ? (open ? T("no retained check is said to fail for the scope; {n} failed there without being confirmed or gave no verdict", {n: loose}) : T("no retained check is said to fail for the scope; {n} gave no verdict there", {n: loose}))
        : T("no retained check fails without what the selection removes"))
      : found.status === "not_prepared" ? T("the tree could not be prepared: no check ran in it")
      : found.status === "undecided" ? (open ? T("no retained check is said to fail for the scope; {n} failed in the tree without being confirmed", {n: open})
        : silent ? T("no check gave a verdict in the tree") : T("the newest run ended without a result"))
      : found.status === "unavailable" ? T("could not be made") : T("not reported");
    const criteria = [];
    if (found.attributed) criteria.push(line(T("Fail on the original once the removed capabilities are taken out: {checks}, {cases} lost",
      {checks: plural(found.attributed, "retained check"), cases: plural(found.cases, "case")}), "gap"));
    if (found.unattributed) criteria.push(line(T("Fail in the tree and are attributed to nothing: {checks}; each stays its author's to make pass", {checks: plural(found.unattributed, "check")}), "gap"));
    if (found.checks && found.removed.names.length) criteria.push(line(T("What the failing checks miss belongs to the removed capabilities: {ids}", {ids: idsText(found.removed)}), "gap"));
    if (found.blocking) criteria.push(line(T("Kept files that still import removed code where they are imported: {n}; while there is one, no check is attributed to the scope", {n: orMore(found.blocking, found.blockingOrMore)}), "gap"));
    if (found.unread) criteria.push(line(T("Kept files that could not be read for what they import: {n}; while there is one, no check is attributed to the scope", {n: found.unread}), "gap"));
    if (found.violations) criteria.push(line(scopeViolations(found), "gap"));
    if (run) {
      const batch = run.batch === "designed" ? T("with the designed tests") : T("with the original's checks"), why = scopeRunReason(run.reason);
      if (run.stopped) criteria.push(line(T("The newest run ({batch}) found more than a job goes on with by itself and stopped the job for its owner", {batch}), "gap"));
      if (run.status === "unavailable") criteria.push(line(why ? T("The newest run ({batch}) could not be made: {why}", {batch, why}) : T("The newest run ({batch}) could not be made", {batch}), "skipped"));
      if (run.status === "not_prepared") criteria.push(line(run.recipesNotPassed
        ? T("The newest run ({batch}) could not prepare its tree as a candidate is prepared: {recipes} did not pass there, and no check ran", {batch, recipes: plural(run.recipesNotPassed, "recipe")})
        : why ? T("The newest run ({batch}) could not prepare its tree as a candidate is prepared, and no check ran: {why}", {batch, why})
        : T("The newest run ({batch}) could not prepare its tree as a candidate is prepared, and no check ran", {batch}), "skipped"));
      if (silent) criteria.push(line(T("In the newest run ({batch}) no check gave a verdict in the tree", {batch}), "skipped"));
      if (run.notRepeated) criteria.push(line(T("In the newest run ({batch}), {checks} failed in the tree once and not the same way in a second run there, so not for the scope",
        {batch, checks: plural(run.notRepeated, "check")}), "skipped"));
      if (run.noSecondVerdict) criteria.push(line(T("In the newest run ({batch}), {checks} failed in the tree once and gave no verdict in a second run there",
        {batch, checks: plural(run.noSecondVerdict, "check")}), "skipped"));
      if (run.notTheScopes) criteria.push(line(T("In the newest run ({batch}), {checks} failed in the tree and no run on the unchanged original confirmed that, so not for the scope",
        {batch, checks: plural(run.notTheScopes, "check")}), "skipped"));
      if (run.undecided && !silent) criteria.push(line(T("In the newest run ({batch}), {checks} gave no verdict in the tree", {batch, checks: plural(run.undecided, "check")}), "skipped"));
    }
    const tree = found.tree;
    if (tree.removed_source || tree.removed_resources || tree.files_changed) criteria.push(line(T("Left out of the tree: source files {source}, resource files {resources}; import statements that only bring them in: removed {removed}, shortened {shortened}, in kept files {files}",
      {source: tree.removed_source, resources: tree.removed_resources, removed: tree.statements_removed, shortened: tree.statements_shortened, files: tree.files_changed}), "done"));
    return item("gate", T("Scope baseline"), scopeFound(found) || (found.status === "passed" && loose) || (found.status === "undecided" && open) ? "gap"
      : found.status === "passed" ? "done" : "unknown",
      {value: headline + (found.attributed && found.removed.names.length ? " · " + idsText(found.removed) : ""),
       rule: T("The original without what the selection removes, with the retained checks run in it as on a candidate. Where a candidate fails a check only as the check fails there for the scope, the check is not sent to an author and is a gap of the delivery. The job's scope-baseline.json names the checks, the places in kept code and the kept files"),
       ...(criteria.length ? {criteria} : {})});
  }
  /* Stage 06: the checks the delivered candidate's comparison set aside for the scope (the result's
     not_criteria, by alias under fails_in_scope_baseline), beside what the freeze's scope baseline found. They
     are gaps of the delivery, never passed checks. Nothing for a delivery without either. */
  function scopeAside(result) {
    const reasons = result.not_criteria && typeof result.not_criteria === "object" && result.not_criteria.by_reason
      && typeof result.not_criteria.by_reason === "object" ? result.not_criteria.by_reason : {};
    const listed = Object.hasOwn(reasons, "fails_in_scope_baseline") ? reasons.fails_in_scope_baseline : null;
    return (Array.isArray(listed) ? listed : []).filter(alias => typeof alias === "string" && /^[A-Za-z0-9_.:-]{1,60}$/.test(alias));
  }
  function scopeAsideItem(result) {
    const aside = scopeAside(result), found = scopeBaseline(result.scope_baseline);
    if (!aside.length && !(found && scopeFound(found))) return null;
    const criteria = [];
    if (aside.length) criteria.push({label: T("Set aside in the delivered candidate's comparison: {checks}", {checks: aside.slice(0, 8).join(", ") + (aside.length > 8 ? ", …" : "")}), status: "gap"});
    if (found && found.attributed) criteria.push({label: T("The scope baseline of the freeze found {checks} failing for the scope, {cases} lost",
      {checks: plural(found.attributed, "retained check"), cases: plural(found.cases, "case")})
      + (found.removed.names.length ? " (" + idsText(found.removed) + ")" : ""), status: aside.length ? "gap" : "done"});
    if (found && found.unattributed) criteria.push({label: T("Failed in the scope baseline's tree and attributed to nothing: {checks}; each stayed a criterion of every candidate",
      {checks: plural(found.unattributed, "check")}), status: "skipped"});
    if (found && (found.blocking || found.unread)) criteria.push({label: T("Kept files that could not be imported or read in that tree: {n}; while there is one, no check is attributed to the scope",
      {n: orMore(found.blocking + found.unread, found.blockingOrMore)}), status: "skipped"});
    if (found && found.violations) criteria.push({label: scopeViolations(found), status: "skipped"});
    return item("gate", T("Set aside for the scope"), aside.length ? "gap" : "done", {
      value: aside.length ? T("{checks} set aside for the scope: each a gap of this delivery, never a passed check", {checks: plural(aside.length, "retained check")})
        : T("no retained check of the delivered candidate was set aside"),
      rule: T("A retained check that the delivered candidate fails only as the original fails it without what the selection removes is no criterion of it: no author is asked to repair such a failure, and the delivery carries the check as a gap (original coverage or baseline incomplete), never as a passed check, so it is completed with gaps at best"),
      criteria});
  }
  const minutes = seconds => seconds == null ? "" : seconds >= 120 ? T("{n} min", {n: Math.round(seconds / 60)}) : T("{n} s", {n: Math.round(seconds)});
  /* A span of hours as "2 h 05 min", a shorter one as minutes() says it. */
  const span = seconds => seconds == null ? "" : seconds < 3600 ? minutes(seconds)
    : T("{h} h {m} min", {h: Math.floor(Math.round(seconds / 60) / 60), m: String(Math.round(seconds / 60) % 60).padStart(2, "0")});

  /* How long the run has taken: from its first record (the host agent's first stage, else its job's first event) to
     now, or to its job's last event once the job has ended. null where no record has a time. */
  function runSpan(view, now) {
    const times = rows => (rows || []).map(row => Date.parse(row && row.time)).filter(Number.isFinite);
    const job = view.job, own = times(view.events), jobs = times(job && job.events);
    const began = Math.min(...own, ...jobs);
    if (!Number.isFinite(began)) return null;
    // (A job that waits for its owner has not ended: the wait is time of the run, and it goes on.)
    const ended = Boolean(job && job.status !== "paused" && TERMINAL.has(job.status));
    const until = ended && jobs.length ? Math.max(...jobs) : now;
    return {seconds: Math.max(0, (until - began) / 1000), ended};
  }

  /* What bounds the step that runs, where the job's records say it: the time its knockouts are given, or how long
     one author session may run. "" for every other step (a test design's sessions have a limit of the program's
     own, which no record of the job states). The sentence under the page's first line ends with it: a step of an
     hour said how long it had run and nothing of how long it could. */
  function stepLimit(view, now) {
    const job = view.job, focus = (view.flow || {}).focus || {}, step = focus.step != null ? ((view.flow || {}).steps || [])[focus.step] : null;
    if (!job || !step || step.state !== "active") return "";
    const ends = Date.parse((((job.step_progress || {}).tool === step.tool && job.step_progress.knockouts) || {}).budget_ends);
    if (Number.isFinite(ends)) return ends > now ? T("the knockouts have {time} more at most", {time: span((ends - now) / 1000)})
      : T("the knockouts' time is up: what is left is not assessed");
    const limit = ((view.progress || {}).limits || {}).runner_timeout;
    if (["run_agent", "run_parallel_agents"].includes(step.tool) && typeof limit === "number" && limit > 0)
      return T("an author session may run {time} at most", {time: span(limit)});
    return "";
  }
  const tokens = value => value == null ? "" : value.toLocaleString("en-US");
  const plural = (n, word) => locale === "zh-CN" && Object.hasOwn(ZH_NOUNS, word) ? ZH_NOUNS[word].replace("{n}", String(n))
    : n + " " + word + (n === 1 ? "" : "s");
  const modeName = mode => MODES[mode] ? T(MODES[mode]) : mode || "";
  const decisionName = action => T(DECISIONS[action] || "Finish this job");
  // A job with performance acceptance on restores its accepted candidate in two more cases than any
  // other job (an optimization after which a benchmark that passed fails, a performance repair that
  // broke behavior), so for it (`performance`) that reason is worded for all three. Any other job
  // reads what it always read.
  const reasonName = (reason, performance) => performance && reason === "restoring_accepted_candidate"
    ? T("the last change broke what had passed") : REASONS[reason] ? T(REASONS[reason]) : reason || "";
  // Whether the job holds its candidates to the original's performance: its owner turned the acceptance on
  // (limits.performance) and the project declares some. Where the project declares none
  // (limits.performance.not_declared, from the job's configuration) no candidate is ever measured or repaired
  // for performance and no benchmark can fail after a change: such a job reads as one without the option.
  const holdsPerformance = limits => Boolean(limits.performance) && limits.performance.not_declared !== true;
  const enumWord = value => Object.hasOwn(ENUM_WORDS, value) ? T(value) : value || "";
  /* A comparison's counts in one line. One whose record was too large to read (run_dashboard._unread_summary:
     `unreadable`) has no counts: the line says that and the record's size, so that it reads neither as a
     comparison still to come nor as one that counted nothing. */
  function suiteText(summary) {
    if (!summary) return "";
    if (summary.unreadable) return T("record too large ({bytes} bytes)", {bytes: tokens(summary.unreadable.bytes)});
    const checks = summary.checks;
    const parts = [T("{n} passed", {n: checks.passed})];
    if (checks.failed) parts.push(T("{n} failed", {n: checks.failed}));
    if (checks.unverified) parts.push(T("{n} unverified", {n: checks.unverified}));
    if (checks.retired) parts.push(T("{n} retired", {n: checks.retired}));
    return parts.join(" · ");
  }
  function suiteStatus(summary) {
    if (!summary) return "pending";
    if (summary.unreadable) return "gap";  // made, and not read: neither a pass nor a failure
    const checks = summary.checks;
    if (checks.failed) return "failed";
    if (checks.unverified) return "gap";
    return checks.passed ? "done" : "gap";
  }
  /* One candidate's comparison with the original on the frozen performance benchmarks, in one line of
     counts. `summary` is what the server made of the owner's record (run_dashboard._performance_summary)
     or the delivery's public result (result.performance): a status, counts, a percentage and where
     it ran. Neither names a benchmark's file or function or holds its sentence. With `detail` (a
     gate, the delivery's item: where a comparison is read in full, not a table's cell) it also says
     for how many criteria the processor time decided, and what that leaves unjudged. A job measures
     what the project itself declares, and a project that declares no performance has nothing to be
     held to (not_declared): that is said as it is, with no count beside it. */
  function performanceText(summary, detail = false) {
    if (!summary) return "";
    if (summary.status === "not_declared") return T("the project declares no performance, so none was held");
    // A candidate's comparison that decided nothing in a job that owed nothing (owedNothing: the server says the
    // gap such a comparison leaves, run_dashboard._owed; the delivery's item has words of its own).
    if (summary.gap === null && ["no_criteria", "not_measured"].includes(summary.status))
      return T("none of the project's performance claims was to be measured against this candidate");
    if (summary.status === "no_criteria") return T("no benchmark became a criterion");
    if (summary.status === "not_measured") return [T("not measured"), reasonName(summary.reason)].filter(Boolean).join(" · ");
    const parts = [T("{passed} of {criteria} benchmarks within the allowed difference", {passed: summary.passed ?? 0, criteria: summary.criteria ?? 0})];
    // "slower" also counts a count test whose bound was exceeded; only a timed one has a percentage.
    if (summary.slower) parts.push(summary.largest_slower_percent != null
      ? T("{n} slower (the slowest by {percent}%)", {n: summary.slower, percent: summary.largest_slower_percent}) : T("{n} slower", {n: summary.slower}));
    if (summary.error) parts.push(T("{n} raised an error", {n: summary.error}));
    if (summary.timed_out) parts.push(T("{n} timed out", {n: summary.timed_out}));
    if (summary.inconclusive) parts.push(T("{n} inconclusive", {n: summary.inconclusive}));
    if (summary.widened) parts.push(T("{n} with a widened allowance", {n: summary.widened}));
    const place = summary.place === "slurm" ? T("on a compute node") : summary.place === "local" ? T("where the job runs")
      : summary.place === "worker" ? T("in the job's process") : "";
    if (place) parts.push(place);
    // The benchmarks whose file is of another language than Python, by that language (a job on Python source says none).
    const spoken = detail && summary.languages && typeof summary.languages === "object" ? Object.entries(summary.languages)
      .filter(([code, n]) => Object.hasOwn(BENCHMARK_LANGUAGES, code) && Number.isInteger(n) && n > 0)
      .map(([code, n]) => T(BENCHMARK_LANGUAGES[code]) + " (" + n + ")") : [];
    if (spoken.length) parts.push(T("benchmarks written in {languages}", {languages: spoken.join(", ")}));
    if (detail && summary.by_processor_time > 0) parts.push(T("{n} judged by processor time: on that machine the seconds of equal code varied more than the tolerance, and for those a candidate is not held to the time it waits (a sleep, a lock, the network, a child process)",
      {n: summary.by_processor_time}));
    // The command claims alone were measured, of code whose behavior comparison left gaps (performance.UNVERIFIED).
    if (summary.behavior === "not_fully_verified") parts.push(T("behavior not fully verified: only the project's own benchmark commands were measured"));
    return parts.join(" · ");
  }
  /* Whether a delivery says that nothing of what the project declares was owed a measurement: its result names
     no gap of performance (`gap` null, performance_evidence.gap) and nothing was measured. Every claim is then
     one the plan said before the job was submitted would not be measured, for a reason that excuses it (a row's
     `excused`). Not so a summary without the key (an attempt's, and a result from before deliveries said their
     gap), nor one whose comparison ran: those are read by their status, as they always were. */
  const owedNothing = summary => Boolean(summary) && summary.gap === null && ["no_criteria", "not_measured"].includes(summary.status);
  // Only a comparison that passed is done; a slower candidate is delivered with a gap, never failed.
  // Where the project declares no performance nothing was to be held: that is neither done nor a gap,
  // the step had nothing to do. So where it declares some and none of it was owed a measurement (owedNothing).
  const performanceStatus = summary => summary.status === "passed" ? "done"
    : summary.status === "not_declared" || owedNothing(summary) ? "skipped" : "gap";
  /* The project's performance claims of a job that measures what the project itself declares
     (result.performance.claims, performance_evidence.claim_rows), one line each for the delivery's
     item. A row's status "measured" says only that a benchmark of the claim is frozen: it was timed
     on the original when the contract was frozen. Whether the delivered code was measured against
     it is the row's `compared` (claimCompared), and the line says which:
     - compared: the claim's id; on which device it was measured, with how many GPUs (a measurement
       uses one at most) against how many the project's own statement names; and the worst its
       criteria showed against the original, or that it decides nothing (a claim without a criterion);
     - not compared: that a benchmark is frozen, for which device, and that the delivered code was
       not measured against it, with why where the row says (`uncompared`), and that it decides
       nothing where it has no criterion. Never "measured on", and no number of GPUs: none was used;
     - no benchmark at all (any other status): not measured, with why.
     A row that says how the job measures its claim (`way`, performance.WAYS) has that in the same
     clause: measured, or frozen, by a designed benchmark or by the project's command it names
     (`command`, a claim's id). Of the claims that are not measured two kinds are told apart. One
     that was owed no measurement (the row's `excused`: the plan said before the job was submitted
     that it would not be measured, for a reason that excuses it) says that. One that says its way
     and is not excused was to be measured, by what its way names: it is one the delivery owes. A
     row that says neither (a job from before rows said their way) reads as it always did.
     A reason is said in the words of CLAIM_REASONS (a code without words there is shown with spaces
     for its underscores). Only a claim that held is done and only one that did not is a gap; a line
     that says what was not measured judges nothing. A result is the job's own record, passed on as
     it is: a row that names no claim is not shown (claimRows), and a value that has not its form is
     not read. [] for a summary that lists no claim (a job that measures its leaves, one from before
     there were scopes). */
  const claimRows = summary => (summary && Array.isArray(summary.claims) ? summary.claims.slice(0, 200) : [])
    .filter(claim => claim && typeof claim === "object" && typeof claim.id === "string" && /^[a-z0-9][a-z0-9-]{0,39}$/.test(claim.id));
  const CLAIM_OUTCOMES = ["passed", "slower", "error", "timed_out", "inconclusive"];  // the worst a compared claim's criteria showed
  // Whether the comparison bound to the delivered code measured a benchmark of the claim. A row written before
  // rows said so (no `compared`) was compared where it has an outcome, and is taken as not compared otherwise.
  const claimCompared = claim => Object.hasOwn(claim, "compared") ? claim.compared === true : CLAIM_OUTCOMES.includes(claim.outcome);
  function claimLines(summary) {
    const outcomes = {passed: T("within the allowed difference"), slower: T("slower than allowed"), error: T("raised an error"),
      timed_out: T("timed out"), inconclusive: T("inconclusive")};
    const code = value => typeof value === "string" && CODE.test(value) ? value : "";
    const words = value => Object.hasOwn(CLAIM_REASONS, value) ? T(CLAIM_REASONS[value]) : value.replaceAll("_", " ");
    return claimRows(summary).map(claim => {
      const why = words(code(claim.reason));
      // The claim's way, where its row says one: a benchmark designed for it, or the command claim it names.
      const designed = claim.way === "designed";
      const command = claim.way === "command" && typeof claim.command === "string" && /^[a-z0-9][a-z0-9-]{0,39}$/.test(claim.command) ? claim.command : "";
      if (claim.status !== "measured") {
        // Owed no measurement; else, where the row says its way, one that was to be measured (the delivery owes it).
        const said = claim.excused === true ? T("not measured, said before the job was submitted")
          : designed ? T("not measured, though it was to be measured by a designed benchmark")
          : command ? T("not measured, though it was to be measured by the project's command {command}", {command})
          : ["command", "none"].includes(claim.way) ? T("not measured, though it was to be measured") : "";
        return {label: claim.id + " · " + (said ? said + (why ? T(": {reason}", {reason: why}) : "")
          : why ? T("not measured: {reason}", {reason: why}) : T("not measured")), status: "notrun"};
      }
      const device = claim.device === "gpu" ? "GPU" : "CPU";
      // The language its benchmark files are written in, where the row names one (another than Python).
      const written = typeof claim.language === "string" && Object.hasOwn(BENCHMARK_LANGUAGES, claim.language)
        ? T("benchmark in {language}", {language: T(BENCHMARK_LANGUAGES[claim.language])}) : "";
      const idle = claim.criteria !== 0 ? "" : why ? T("decides nothing: {reason}", {reason: why}) : T("decides nothing");
      if (!claimCompared(claim)) {
        // Why its benchmarks were not measured in a comparison that ran for others: no GPU where it ran, or a reason of the list.
        // Said of the comparison, not of the design (CLAIM_REASONS words the design's).
        const comparing = {no_gpu_available: T("no GPU could be had"), budget_exhausted: T("the job's time ran out before it was measured"),
          export_unavailable: T("a tree could not be exported to measure it")};
        const left = Object.hasOwn(comparing, code(claim.uncompared)) ? comparing[code(claim.uncompared)] : words(code(claim.uncompared));
        return {label: [claim.id,
          designed ? T("designed benchmark frozen on {device} (timed on the original when the contract was frozen)", {device})
            : command ? T("the project's command {command} frozen on {device} (timed on the original when the contract was frozen)", {command, device})
            : T("benchmark frozen on {device} (timed on the original when the contract was frozen)", {device}),
          written,
          left ? T("the delivered code was not measured against it: {reason}", {reason: left}) : T("the delivered code was not measured against it"),
          idle].filter(Boolean).join(" · "), status: "notrun"};
      }
      const named = Number.isInteger(claim.claimed_gpus) && claim.claimed_gpus > 0 ? claim.claimed_gpus : 0;
      const gpus = plural(claim.gpus === 1 ? 1 : 0, "GPU");
      const where = (designed ? T("measured by a designed benchmark on {device} with {gpus}", {device, gpus})
        : command ? T("measured by the project's command {command} on {device} with {gpus}", {command, device, gpus})
        : T("measured on {device} with {gpus}", {device, gpus})) + (named ? T(" (the project names {n})", {n: named}) : "");
      const decided = Object.hasOwn(outcomes, claim.outcome);
      return {label: [claim.id, where, written, decided ? outcomes[claim.outcome] : idle].filter(Boolean).join(" · "),
        status: !decided ? "skipped" : claim.outcome === "passed" ? "done" : "gap"};
    });
  }
  /* The claims in numbers, before their lines. Where a comparison ran (`ran`): how many were measured on the
     delivered code, how many of those on a GPU and how many of those decide nothing; how many have a frozen
     benchmark the delivered code was not measured against; and how many have no benchmark. Where none ran
     nothing was measured on the delivered code, so only this is said: how many have a frozen benchmark, and how
     many have none. [] for a summary that lists no claim. */
  function claimCounts(summary, ran) {
    const rows = claimRows(summary), frozen = rows.filter(claim => claim.status === "measured"), compared = frozen.filter(claimCompared);
    const none = rows.length - frozen.length, left = frozen.length - compared.length;
    if (!rows.length) return [];
    if (!ran) return [T("{frozen} of {claims} performance claims of the project with a frozen benchmark, {none} with none",
      {frozen: frozen.length, claims: rows.length, none})];
    const onGpu = compared.filter(claim => claim.gpus === 1).length, idle = compared.filter(claim => claim.criteria === 0).length;
    return [T("{measured} of {claims} performance claims of the project measured on the delivered code", {measured: compared.length, claims: rows.length}),
      onGpu ? T("{n} of them on a GPU", {n: onGpu}) : "", idle ? T("{n} of them deciding nothing", {n: idle}) : "",
      left ? T("{n} with a frozen benchmark not measured on the delivered code", {n: left}) : "",
      none ? T("{n} with no benchmark", {n: none}) : ""].filter(Boolean);
  }
  /* The command claims of a job whose manifest declares the project's own benchmark commands
     (performance_evidence.command_rows), for the performance item of an attempt and of the delivery: one line
     for each number of a claim that ran on the original when the contract was frozen, and one line for a claim
     that did not, with why.
     - a number the comparison measured on both sides: the claim's id and the number's name, which direction is
       the better one, the medians of the original and of the candidate, how much worse or better the candidate
       is with what it was allowed, the spread of the original's repeats with the spread a criterion may have,
       and the verdict;
     - a number the comparison has no figures for: the verdict with why (the command failed, the output does not
       hold the number), or that the delivered code was not measured against it, with the original's figure of
       the freeze;
     - a number that is no criterion says so, with why (not stable enough, with the spread that was measured).
     Only a criterion that held is done and only one that did not is a gap. A row or a number that has not its
     form is not shown. [] for a summary that lists no command claim. */
  const commandRows = summary => (summary && Array.isArray(summary.commands) ? summary.commands.slice(0, 8) : [])
    .filter(row => row && typeof row === "object" && typeof row.id === "string" && /^[a-z0-9][a-z0-9-]{0,39}$/.test(row.id));
  function commandLines(summary) {
    const outcomes = {passed: T("within the allowed difference"), slower: T("worse than allowed"), error: T("raised an error"),
      timed_out: T("timed out"), inconclusive: T("inconclusive")};
    const code = value => typeof value === "string" && CODE.test(value) ? value : "";
    const words = value => Object.hasOwn(COMMAND_REASONS, value) ? T(COMMAND_REASONS[value])
      : Object.hasOwn(COMMAND_OUTCOMES, value) ? T(COMMAND_OUTCOMES[value]) : value.replaceAll("_", " ");
    const figure = value => typeof value === "number" && Number.isFinite(value) ? String(Math.round(value * 1000) / 1000) : "?";
    const has = value => typeof value === "number" && Number.isFinite(value);
    const lines = [];
    for (const row of commandRows(summary)) {
      const numbers = (Array.isArray(row.numbers) ? row.numbers : []).slice(0, 9)
        .filter(number => number && typeof number === "object" && typeof number.name === "string" && /^[a-z][a-z0-9_]{0,39}$/.test(number.name));
      if (row.status !== "measured" || !numbers.length) {
        const why = words(code(row.reason));
        lines.push({label: row.id + " · " + (why ? T("not measured: {reason}", {reason: why}) : T("not measured")), status: "notrun"});
        continue;
      }
      for (const number of numbers) {
        const name = row.id + " · " + number.name + " (" + (number.direction === "higher" ? T("higher is better") : T("lower is better")) + ")";
        const why = words(code(number.reason)), criterion = number.criterion === true;
        const spread = has(number.spread_percent) ? T("the original's repeats differ by {spread}% (a criterion may by {allowed}%)",
          {spread: figure(number.spread_percent), allowed: figure(number.max_spread_percent)}) : "";
        const aside = criterion ? "" : why ? T("no criterion: {reason}", {reason: why}) : T("no criterion");
        if (row.compared === true && has(number.original) && has(number.candidate)) {
          const worse = !has(number.slower_percent) ? "" : number.slower_percent > 0
            ? T("{percent}% worse (allowed {allowed}%)", {percent: figure(number.slower_percent), allowed: figure(number.tolerance_percent)})
            : T("{percent}% better", {percent: figure(-number.slower_percent)});
          const verdict = !criterion ? aside : Object.hasOwn(outcomes, number.status)
            ? outcomes[number.status] + (why && ["inconclusive", "error"].includes(number.status) ? T(": {reason}", {reason: why}) : "") : "";
          lines.push({label: [name, T("original {original}, candidate {candidate}", {original: figure(number.original), candidate: figure(number.candidate)}),
            worse, spread, verdict].filter(Boolean).join(" · "), status: !criterion ? "skipped" : number.status === "passed" ? "done" : "gap"});
        } else {
          const frozen = has(number.original) ? T("original {original} when the contract was frozen", {original: figure(number.original)}) : "";
          const verdict = !criterion ? aside : row.compared !== true
            ? (code(row.uncompared) ? T("the delivered code was not measured against it: {reason}", {reason: words(code(row.uncompared))})
              : T("the delivered code was not measured against it"))
            : Object.hasOwn(outcomes, number.status) ? outcomes[number.status] + (why ? T(": {reason}", {reason: why}) : "") : "";
          lines.push({label: [name, frozen, spread, verdict].filter(Boolean).join(" · "),
            status: !criterion || row.compared !== true ? "notrun" : number.status === "passed" ? "done" : "gap"});
        }
      }
    }
    return lines;
  }
  /* Which phase of the newest round the live job is in (only meaningful while running). */
  function livePhase(m) { return m.job && !m.terminal ? m.job.phase || "" : ""; }

  /* Sub-steps, gates and decisions of one stage, with live status, for the detail panel. */
  // The controls the job record offers (execution.ExecutionController.status); the review service decides again.
  function jobActions(job) {
    const labels = {cancel: T("Cancel run"), resume: T("Resume from the last checkpoint"), cleanup: T("Retry cleanup")};
    return (job.actions || []).map(action => ({
      label: labels[action], path: "/api/jobs/" + job.job_id + "/" + action,
      body: {operation_contract_digest: job.operation_contract_digest},
      // Only a job with a checkpoint is resumed, and it has none before its contract is sealed: the question says both.
      ...(action === "cancel" ? {confirm: T("Cancel this run? A run cancelled after its contract was sealed can be resumed later from its last checkpoint; one cancelled during its freeze cannot, and starts again as a new job.")} : {})}));
  }
  // What a job that ended without a result says of its end: its record's error, in the job's own words. One end
  // has the page's words, in the page's language: a worker stopped in the freeze (the record's ``interrupted``,
  // execution.FREEZE_INTERRUPTED), which no resume continues. Before, the page said of it what the record said of
  // any worker that is gone, and offered nothing that told the owner to start again.
  function endedText(job) {
    return job.interrupted === "freeze" ? T("Interrupted during the freeze: the job's worker stopped before the contract was sealed. An interrupted freeze cannot be resumed (the job has no checkpoint yet); start a new job.") : job.error || "";
  }
  // Why a paused job waits (job.pause, execution._pause), for the stage it stopped in.
  function pauseText(job) {
    const pause = job.pause || {};
    return pause.reason === "awaiting_clarification"
      // Where the page can take the answer itself (the job's review serves: its controls are offered), it says so first.
      ? (job.actions || []).length
        ? T("Paused: the controller waits for the owner's answer to {ids}. Answer below (or with nanolize job-answer), then resume the job.", {ids: (pause.awaiting || []).join(", ")})
        : T("Paused: the controller waits for the owner's answer to {ids} (nanolize job-answer). Resume the job after answering.", {ids: (pause.awaiting || []).join(", ")})
      : pause.reason === "awaiting_authorization"
      ? T("Paused: the controller waits for the owner to authorize {ids} (nanolize job-authorize). Resume the job after authorizing.", {ids: (pause.awaiting || []).join(", ")})
      : pause.reason === "owner_hold" ? T("Paused for the owner between two steps. Resume the job to continue.")
      : pause.reason === "budget_exhausted" ? T("Paused: the job's run time is spent and no accepted candidate can be delivered. Add run time to continue (nanolize job-resume --add-seconds N); the job's last event says what else it can do.")
      : pause.reason === "token_budget_exhausted" ? T("Paused: the owner's token limit is spent and no accepted candidate can be delivered. Add tokens to continue (nanolize job-resume --add-tokens N); the job's last event says what else it can do.")
      : pause.reason === "check_executor_unavailable" ? T("Paused: this job's checks cannot be run where they are to run (a compute node that cannot be used, or a machine without the GPUs they ask for). The job's last event says what its owner can do.")
      : pause.reason === "checks_unrunnable" ? T("Paused: some of this job's checks need a GPU and none can be used here. Exclude them (nanolize job-resume --exclude-unrunnable) or resume where a GPU is available.")
      : pause.reason === "original_changed" ? T("Paused: what the original's checks read changed while the job's first baseline was captured, and nothing of that capture was kept. Resume the job once the cause is gone: its baseline is captured again. The job's last event says what changed.")
      : pause.reason === "runner_trial_failed" ? T("Paused: a runner of this job did not pass the trial that a launch begins with, before anything else was run in that launch. Repair the runner or its settings, then resume the job: the trial is made again. The job's last event says which runner failed and how. If its only fault is that it reports no usage, a job started without the trial runs it as before, with its usage uncounted (nanolize review --no-runner-trial, or runner_trial=false).")
      : pause.reason === "controller_unavailable" ? T("Paused at a stop that only the job's controller may override (an original baseline that is no usable behavior oracle, or a comparison that saw frozen inputs change). Either its agent did not answer, or the stop came where no controller round is held: before the job's first full comparison, or in a draft job. Resume the job once the cause is gone: the agent is asked again, or the step is taken again. What the job has made so far is kept; its last event says which of the two it was.")
      // execution.ScopeFailures, raised in the freeze by job_tools.freeze._scope_baseline: a resumed freeze reuses
      // the run, and what it found stays on record for every comparison of a candidate.
      : pause.reason === "scope_failures" ? T("Paused in its freeze: one run of the scope baseline found more than a job goes on with by itself. Each finding is a check of a kept capability that the run newly shows failing on the original once what the selection removes is taken out, twice and the same way, and passing on the original unchanged; such a check is a finding also where the baseline's tree attributes no check. The job has called no author since. Either cancel it and start a job with a corrected selection (keep the capability, declare the dependency, move the file to a kept capability or carry it), or resume it: it goes on with what it found. A check that a candidate then fails only as the scope baseline shows it failing is never sent to an author, and a delivery carries it as a gap; where a kept file cannot be imported in the baseline's tree, no check is attributed to the scope and each stays its author's to make pass. The job's events say how many findings and for which capabilities; its scope-baseline.json names the checks with what each misses, the places in kept code that use a removed name, and the kept files that cannot be imported.")
      : T("Paused: the job waits for its owner.");
  }

  /* What a paused job needs from its owner, for the top of the page. The questions or revision
     requests it waits for are shown in full (a controller job's ledger): an id alone asks nothing.
     Any other pause is explained by the job's last event, which names what stopped it. One pause
     may not be: the main job of a pair that waits for its owner's word on its scope baseline notes
     after it what became of its draft job, so its last event is that note. (A call by hand no longer
     says the note again: job_debug._still_waiting says the newest event of the pause that is no note,
     which is the pause's own words unless another event without a code came after them.) For that
     pause the box first says what the baseline found, from the job's record and not from its events. */
  function pauseNeeds(view) {
    const job = view.job;
    if (!job || job.status !== "paused") return [];
    const pause = job.pause || {}, ledger = (view.progress || {}).ledger || {}, awaited = new Set(pause.awaiting || []);
    // A question can be answered on the page while the job's review serves (its controls are then offered): what
    // the answer is sent with. A revision request is authorized by its owner's command, never from a page.
    const open = (rows, label, text) => (rows || []).filter(row => row.waiting || awaited.has(row.id))
      .map(row => ({label: T(label, {id: row.id || "?"}), text: row[text] || "", ...(text === "question" && (job.actions || []).length && row.id
        ? {ask: {path: "/api/jobs/" + job.job_id + "/answer", id: row.id,
                 body: {operation_contract_digest: job.operation_contract_digest, request_id: row.id}}} : {})}));
    if (pause.reason === "awaiting_clarification" || pause.reason === "awaiting_authorization") {
      const asked = pause.reason === "awaiting_clarification" ? open(ledger.questions, "Question {id}", "question")
        : open(ledger.revisions, "Revision request {id}", "reason");
      if (asked.length) return asked;
    }
    if (pause.reason === "owner_hold") return [];  // the owner paused it: nothing stopped the job
    const last = (job.events || [])[(job.events || []).length - 1];
    const said = last && last.message ? [{label: T("The job's last event"), text: last.message}] : [];
    const found = pause.reason === "scope_failures" ? scopeBaselineItem(((view.progress || {}).freeze || {}).scope_baseline) : null;
    return found ? [{label: found.label, text: found.value}, ...said] : said;
  }

  /* ------------------------------ kept code, what an edition leaves out, a pair on one machine ------------------------------
     What a delivery says of the code it holds as the original's (the manifest's carry, and what the job kept
     because nothing on this machine verifies it), of the capabilities this edition does not include, of what
     its size figures are made of, and of a pair whose two jobs ran on one machine. A result is the job's own
     record, passed on as it is, and a job that ran before these fields were written has none of them: every
     reader below takes what has its form and leaves the rest out, so a block whose data is absent is absent
     and such a job's page is what it was. */
  const dict = value => value && typeof value === "object" && !Array.isArray(value) ? value : {};
  const records = value => (Array.isArray(value) ? value : []).filter(entry => entry && typeof entry === "object" && !Array.isArray(entry));
  const strings = value => (Array.isArray(value) ? value : []).filter(text => typeof text === "string" && text);
  const amount = value => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;
  // The first of a list as a line says them, and how many more there are (as the page cuts its other lists).
  const some = (list, limit = 20) => [...list.slice(0, limit), ...(list.length > limit ? [T("+{n} more", {n: list.length - limit})] : [])].join(", ");
  const capabilityCount = n => n === 1 ? T("1 capability") : T("{n} capabilities", {n});
  const tokenCount = n => T("{tokens} tokens", {tokens: tokens(n)});
  // A code of the job's records in words: the page's own where it has them, else the code with spaces.
  const codeWords = (table, value) => typeof value !== "string" || !CODE.test(value) ? ""
    : Object.hasOwn(table, value) ? T(table[value]) : value.replaceAll("_", " ");
  /* Why a capability is kept as the original's or left out of an edition (the manifest's carried_capabilities
     and dropped_capabilities: capabilities.py holds the table of reasons), by the group the page shows it in.
     The table's group "chosen" is two rows here, what the owner named apart from what the rule found; a
     capability that would have been left out and that kept code imports has a row of its own, whatever left
     it unverified. Files have reasons that no capability has, where a record counts them by reason: "data" is
     the pure data tables a conversion carries without being asked (data_table), "files" a carried file that
     belongs to no capability declared as carried (file_choice: a table, a resource, a path its owner named).
     "unstated" is a kept capability no record gives a reason for (a manifest that lists files to carry and
     declares no capability). The review page holds the same tables (planner.js), and a test holds the two equal. */
  const KEEP_GROUPS = {owner_choice: "chosen", kept_by_rule: "rule", data_table: "data", file_choice: "files", not_importable: "environment",
    original_check_failed: "environment", no_case_on_original: "environment", needs_gpu: "hardware", all_cases_skipped: "hardware",
    skipped_for_missing_package: "environment", cause_not_readable: "environment", gpu_not_in_time: "environment",
    check_stopped: "environment",
    gpus_beyond_node: "hardware", compiled_code: "no_valid_test", no_valid_test: "no_valid_test", needed_by_kept: "needed_by_kept",
    needed_by_scope: "scope"};
  const KEEP_GROUP_LABELS = {chosen: "You named it", rule: "By the rule", data: "Data tables", files: "Single files", environment: "The environment",
    hardware: "No such hardware on this machine", no_valid_test: "No valid test", needed_by_kept: "Kept code needs it",
    scope: "The selected scope needs it", unstated: "No reason recorded"};
  const KEEP_REASONS = {owner_choice: "named in carry=, or kept on the review page", kept_by_rule: "device kernel code that carry=auto found",
    not_importable: "a module of it does not import here", original_check_failed: "its check fails on the original",
    no_case_on_original: "its check ran no case on the original", needs_gpu: "it needs a GPU that cannot be had",
    all_cases_skipped: "every test case of it is skipped on this machine",
    skipped_for_missing_package: "its test cases are all skipped: a package is not installed",
    cause_not_readable: "its test cases are all skipped and the cause cannot be read",
    gpu_not_in_time: "its GPU batch did not start in time (the queue was busy)",
    check_stopped: "its check was stopped by another process on both of its starts",
    gpus_beyond_node: "its checks ask for more GPUs than this machine or any node has",
    compiled_code: "compiled code that no knockout reaches", no_valid_test: "no valid test when the freeze ended",
    needed_by_kept: "kept code imports it", needed_by_scope: "code or a check of the selected scope needs it"};
  const keepGroup = entry => Object.hasOwn(KEEP_GROUPS, entry.reason) ? KEEP_GROUPS[entry.reason]
    : Object.hasOwn(KEEP_GROUP_LABELS, entry.group) ? entry.group : "unstated";

  /* What a delivery holds as the original's, byte for byte (result.carried_files, and of the capabilities
     without a valid test result.untested_capabilities), group by group: the capabilities of each, and its
     files and tokens where the record counts them by reason (carried_files.by_reason). ``verified`` and
     ``unverified``: how many of the kept capabilities a valid test verifies (one the owner named or the rule
     found still gets its tests) and how many none does. ``loose``: the kept files that belong to no declared
     capability. ``leftOut``: the files the manifest lists to keep that went with capabilities the selection
     leaves out (carried_files.left_out), which the delivery does not hold. null for a delivery that holds
     nothing so. */
  function keptView(result) {
    const carried = dict(result.carried_files), untested = dict(result.untested_capabilities), cause = dict(untested.by_cause);
    // Kept and verified by no valid test: what the job found so at its seal, and what it kept by itself when its freeze ended.
    const blind = new Set([...strings(untested.carried), ...strings(untested.carried_in_freeze)]);
    const groupOf = new Map(), sized = new Map();
    const place = (id, group) => { if (!groupOf.has(id)) groupOf.set(id, group); };
    for (const id of strings(untested.needed_by_kept)) place(id, "needed_by_kept");
    for (const entry of records(carried.capabilities)) if (typeof entry.capability === "string" && entry.capability) place(entry.capability, keepGroup(entry));
    // Kept because a process stopped a check of theirs twice (check_stopped): nothing is to be repaired for them.
    const stopped = new Set([...records(carried.capabilities).filter(entry => entry.reason === "check_stopped").map(entry => entry.capability),
      ...strings(dict(dict(carried.by_reason).check_stopped).capabilities)]);
    for (const id of strings(carried.by_rule)) place(id, "rule");
    for (const id of strings(carried.for_scope)) place(id, "scope");
    for (const [reason, said] of Object.entries(dict(carried.by_reason))) {
      const group = keepGroup({reason, group: reason});
      if (group === "unstated" || !said || typeof said !== "object") continue;
      const held = sized.get(group) || {};
      for (const key of ["files", "tokens"]) if (amount(said[key]) != null) held[key] = (held[key] || 0) + said[key];
      sized.set(group, held);
      for (const id of strings(said.capabilities)) place(id, group);
    }
    // What the job kept by itself has no declaration in the reviewed manifest: its cause is the job's own word.
    for (const group of ["environment", "hardware", "no_valid_test"]) for (const id of strings(cause[group])) if (blind.has(id)) place(id, group);
    for (const id of blind) place(id, "unstated");
    const parts = dict(dict(result.size_parts).carried), all = dict(result.repository_size);
    // (A conversion's report lists the carried files where a delivery counts them: either is their number.)
    const files = (Array.isArray(carried.files) ? carried.files.length : amount(carried.files)) ?? amount(parts.files) ?? amount(all.carried_files);
    if (!groupOf.size && !files) return null;
    const groups = Object.keys(KEEP_GROUP_LABELS).map(group => ({group, ids: [...groupOf].filter(([, at]) => at === group).map(([id]) => id),
      files: (sized.get(group) || {}).files ?? null, tokens: (sized.get(group) || {}).tokens ?? null}))
      .filter(row => row.ids.length || row.files || row.tokens)
      .map(row => row.group === "environment" && row.ids.length && row.ids.every(id => stopped.has(id)) ? {...row, rerun: true} : row);
    const unverified = [...groupOf.keys()].filter(id => blind.has(id)).length;
    return {capabilities: groupOf.size, verified: groupOf.size - unverified, unverified, files,
      tokens: amount(carried.tokens) ?? amount(parts.tokens) ?? amount(all.carried_tokens), groups, loose: amount(carried.files_without_reason) || 0,
      // The files the manifest keeps that are not in this delivery: they went with capabilities the selection leaves out.
      leftOut: amount(dict(carried.left_out).files) || 0, leftOutTokens: amount(dict(carried.left_out).tokens),
      // What the job kept without a decision when its freeze ended (untested_capabilities.undecided): nothing was
      // found that needs it, and that many checks that stay do not say what they need. Apart from "kept code needs it".
      undecided: strings(untested.undecided), undecidedChecks: amount(untested.undecided_checks) || 0};
  }
  const keptUndecided = kept => !kept.undecided.length ? "" : T("Kept without a decision: {names}", {names: some(kept.undecided)}) + " — "
    + T("nothing was found that needs them; checks that stay and do not say what they need: {n}", {n: kept.undecidedChecks});
  // One group of kept code in a line: its name, its capabilities, its files and tokens, and for what the
  // environment left unverified what its owner can do about it.
  const keptGroupLine = row => [T(KEEP_GROUP_LABELS[row.group]) + (row.ids.length ? T(": {names}", {names: some(row.ids)}) : ""),
    row.files != null ? plural(row.files, "file") : "", row.tokens != null ? tokenCount(row.tokens) : ""].filter(Boolean).join(" · ")
    + (row.group !== "environment" ? "" : " — " + (row.rerun ? T("run again: another process stopped their checks, and nothing is to be repaired")
      : T("repair the test environment and run again")));
  const keptTotals = kept => [kept.capabilities ? capabilityCount(kept.capabilities) : "", kept.files != null ? plural(kept.files, "file") : "",
    kept.tokens != null ? tokenCount(kept.tokens) : ""].filter(Boolean).join(" · ");
  const keptChecked = kept => !kept.capabilities ? "" : !kept.unverified ? T("each of them verified by a check")
    : !kept.verified ? T("none of them verified by a check on this machine")
    : T("{verified} of them verified by a check, {unverified} by none", {verified: kept.verified, unverified: kept.unverified});
  /* Whether the job counted kept code as no gap of its delivery. A job that says what its size is made of
     (result.size_parts) ran under that rule, and a delivery that succeeded has no gap at all; one made before
     the rule may have recorded a kept capability without a valid test as a gap, and the page does not say of
     such a record what the record itself contradicts. */
  const keptIsNoGap = job => job.status === "succeeded" || Boolean(job.result && job.result.size_parts && typeof job.result.size_parts === "object");

  /* The capabilities a delivery does not include because nothing on this machine can verify them
     (result.dropped_capabilities; a result that only names them, under untested_capabilities.dropped, has
     their ids): each with its reason, whether the host left it out before Submit or the job when its freeze
     ended, and its files and tokens. ``tokens``: all of them together, as the size's parts say it, else the
     sum where every row has a number. null for a delivery that leaves none out. */
  function droppedView(result) {
    const listed = records(result.dropped_capabilities).filter(entry => typeof entry.capability === "string" && entry.capability);
    const found = listed.length ? listed : strings(dict(result.untested_capabilities).dropped).map(capability => ({capability}));
    if (!found.length) return null;
    const sum = key => found.every(entry => amount(entry[key]) != null) ? found.reduce((total, entry) => total + entry[key], 0) : null;
    return {rows: found.map(entry => ({id: entry.capability, group: keepGroup(entry), reason: codeWords(KEEP_REASONS, entry.reason),
        when: ["before_submit", "freeze"].includes(entry.when) ? entry.when : null, files: amount(entry.files), tokens: amount(entry.tokens)})),
      tokens: amount(dict(dict(result.size_parts).dropped).tokens) ?? sum("tokens"), files: sum("files")};
  }
  /* What stands first under the status of a run that delivered an edition without some of its capabilities:
     which, why, and what to type to keep them. null for every other run. */
  function droppedNote(view) {
    const job = view.job;
    if (!job || !["succeeded", "completed_with_gaps", "delivered_with_failures"].includes(job.status)) return null;
    const dropped = droppedView(dict(job.result));
    return dropped ? {text: T("Not in this edition: {names} (cannot be verified on this machine).", {names: some(dropped.rows.map(row => row.id))}),
      how: T("To keep them, write untested=keep or put their paths into carry=.")} : null;
  }

  /* What a delivery's tokens are made of (result.size_parts), part by part: what authors rewrote smaller, which
     alone is compression; what went with capabilities the edition does not include; what is kept as the
     original's and counts on neither side. Each part with its words for a line and, for the detail, what it
     means. [] for a result without the parts; a part whose numbers are missing is left out. */
  function sizeParts(result) {
    const parts = dict(result.size_parts), rewritten = dict(parts.rewritten), dropped = dict(parts.dropped), carried = dict(parts.carried), out = [];
    const before = amount(rewritten.original_tokens), after = amount(rewritten.delivered_tokens);
    if (before != null && after != null) out.push({part: "rewritten", means: T("what authors rewrote smaller: this is the compression"),
      text: after <= before ? T("rewritten smaller: {saved} tokens fewer ({before} → {after})", {saved: tokens(before - after), before: tokens(before), after: tokens(after)})
        : T("rewritten larger: {added} tokens more ({before} → {after})", {added: tokens(after - before), before: tokens(before), after: tokens(after)})});
    const gone = Array.isArray(dropped.capabilities) ? dropped.capabilities.length : amount(dropped.capabilities);
    if (amount(dropped.tokens) != null) out.push({part: "dropped", means: T("gone with capabilities this edition does not include: not compression"),
      text: T("not in this edition: {tokens} tokens", {tokens: tokens(dropped.tokens)}) + (gone ? " (" + capabilityCount(gone) + ")" : "")});
    if (amount(carried.tokens) != null) out.push({part: "carried", means: T("in the original and in the delivery alike, outside the ratio"),
      text: T("kept as the original's: {tokens} tokens", {tokens: tokens(carried.tokens)}) + (amount(carried.files) ? " (" + plural(carried.files, "file") + ")" : "")});
    return out;
  }
  /* A delivery's size as the top of the page says it. The job's own figure (result.size: what authors wrote
     against the original of it) stands alone, as it always did, where the delivery holds nothing as the
     original's. Where it does, the whole repository's figure (result.repository_size, the kept files on both
     sides) stands beside it and each says which it is: the first number alone was read as the second. After
     them, what the tokens are made of, where the result says it: code that left with a capability must not
     read as compression. */
  function sizeFacts(result) {
    const size = dict(result.size), all = dict(result.repository_size), parts = sizeParts(result), facts = [];
    const figure = said => T("{tokens} tokens · {percent}% of the original's {baseline}", {tokens: tokens(said.total_tokens),
      percent: Math.round(said.retained_percent * 10) / 10, baseline: tokens(said.baseline_tokens)});
    const both = ["total_tokens", "baseline_tokens", "retained_percent"].every(key => typeof all[key] === "number" && Number.isFinite(all[key]));
    if (size.total_tokens != null && size.baseline_tokens != null && size.retained_percent != null)
      facts.push(both ? {label: T("Rewritten part"), value: figure(size), note: T("the job's own figure: the kept files count on neither side")}
        : {label: T("Size"), value: figure(size)});
    // The base is the whole original (the review's "can shrink to" is of what the selection holds): said beside it.
    if (both) facts.push({label: T("Whole repository"), value: figure(all), note: T("of the whole original, kept files counted on both sides")});
    if (parts.length) facts.push({label: T("Where the tokens went"), value: parts.map(part => part.text).join(" · "),
      note: T("only what was rewritten smaller is compression")});
    return facts;
  }

  /* A pair whose two jobs run on one machine (a local pair: pair on where no scheduler is installed), as the
     job's records say it: the delivery's result.pair once there is one, before it the job's public pair record
     (job.pair) and its events by their codes (local_pair, processes_isolated or processes_by_instruction,
     check_rerun_after_signal, beside_draft_job, session_commands_read). ``processes``: "isolated" (every
     session in a process space of its own) or "by_instruction" (every session told in its prompt to leave
     other processes alone), null while no record says which. ``commands``: what reading the sessions'
     commands found, null until they are read (when the job delivers): how many sessions and commands were
     read, and by kind (listing or inspecting processes, stopping them by name or pattern, signalling a process
     id) which session of which job and role ran how many of which rule (the result names no command's text:
     that is in the job's own record), with what could not be read. ``said``: the job's own words for what only
     an event tells yet. null for every other job. */
  function pairView(view) {
    const job = view.job;
    if (!job) return null;
    const result = dict(dict(job.result).pair), named = dict(job.pair), told = new Map();
    for (const event of records(job.events)) for (const code of strings(event.codes))
      told.set(code, [...(told.get(code) || []), typeof event.message === "string" ? event.message : ""]);
    if (result.place !== "here" && named.place !== "here" && !told.has("local_pair")) return null;
    const modes = ["isolated", "by_instruction"];
    const processes = modes.find(mode => mode === result.processes) || modes.find(mode => mode === named.processes)
      || (told.has("processes_isolated") ? "isolated" : told.has("processes_by_instruction") ? "by_instruction" : null);
    const clip = text => text.length > 300 ? text.slice(0, 300) + "…" : text;
    const text = value => typeof value === "string" && value ? clip(value) : "";
    // A row as a line: whose sessions they were (the job, the role, the session), what they ran (the rule that
    // names the kind of command, or a command itself where a record holds one), and how often.
    const row = entry => {
      if (typeof entry === "string" && entry) return {line: clip(entry), count: 1};
      const what = entry && typeof entry === "object" ? text(entry.command) || text(entry.rule) : "";
      if (!what) return null;
      const who = [Object.hasOwn(PAIR_JOBS, entry.job) ? T(PAIR_JOBS[entry.job]) : text(entry.job), text(entry.role), text(entry.session)].filter(Boolean).join(" · ");
      const times = amount(entry.count) ?? 1;
      return {line: [who, what].filter(Boolean).join(": ") + (times > 1 ? " ×" + times : ""), count: times};
    };
    const read = result.session_commands && typeof result.session_commands === "object" ? result.session_commands : null;
    // One kind of them: its rows, and how many commands they are. Where the result names more rows than it
    // lists (omitted), that is their least number (``more``): each row it left out is a command at least.
    const kind = name => {
      const found = (Array.isArray(read[name]) ? read[name] : []).map(row).filter(Boolean), left = amount(dict(read.omitted)[name]) || 0;
      return {lines: found.map(entry => entry.line), count: found.reduce((sum, entry) => sum + entry.count, 0) + left, more: left > 0};
    };
    const word = code => typeof code === "string" && CODE.test(code) ? code.replaceAll("_", " ") : "";
    return {processes, draft: [result.draft_job_id, named.partner_job_id].find(id => typeof id === "string" && id) || null,
      commands: read ? {sessions: amount(read.sessions), commands: amount(read.commands), looked: kind("list"),
        byName: kind("signal_by_name"), byId: kind("signal_by_id"), unread: strings(read.not_read).map(clip)} : null,
      // The gate decisions lost to time or to instability while the draft job worked beside this one, one a line.
      beside: Array.isArray(result.beside_draft) ? records(result.beside_draft).map(entry => [Object.hasOwn(PAIR_GATES, entry.gate) ? T(PAIR_GATES[entry.gate]) : word(entry.gate),
        text(entry.item), word(entry.reason)].filter(Boolean).join(" · ")).filter(Boolean) : null,
      reruns: (told.get("check_rerun_after_signal") || []).length,
      // Runs that a signal stopped and that were started once more (result.pair.second_runs), by job and by side.
      second: (() => {
        const found = dict(result.second_runs), side = (job, name) => amount(dict(found[job])[name]) || 0;
        const counts = {main: [side("main", "original"), side("main", "candidate")], draft: [side("draft", "original"), side("draft", "candidate")]};
        const lines = records(found.runs).map(entry => [Object.hasOwn(PAIR_JOBS, entry.job) ? T(PAIR_JOBS[entry.job]) : word(entry.job), word(entry.side),
          Object.hasOwn(PAIR_GATES, entry.gate) ? T(PAIR_GATES[entry.gate]) : word(entry.gate), text(entry.item),
          amount(entry.signal) != null ? T("signal {n}", {n: entry.signal}) : "", word(entry.second)].filter(Boolean).join(" · ")).filter(Boolean);
        return [...counts.main, ...counts.draft].some(Boolean) || lines.length ? {counts, lines, more: amount(found.omitted) || 0} : null;
      })(),
      // A session that was started outside the process space the record says (the event session_not_isolated).
      loose: (told.get("session_not_isolated") || []).filter(Boolean).map(clip),
      warnings: (Array.isArray(result.warnings) ? strings(result.warnings) : strings(named.warnings)).map(clip),
      said: {commands: (told.get("session_commands_read") || []).filter(Boolean).slice(-1)[0] || "",
        beside: (told.get("beside_draft_job") || []).filter(Boolean)}};
  }
  // The two jobs of a pair, and the gates of the main job that can lose a decision beside the draft job (result.pair.beside_draft).
  const PAIR_JOBS = {main: "main job", draft: "draft job"};
  const PAIR_GATES = {baseline: "the baseline", design: "the test design", performance: "the performance measurement", check: "a check's run"};
  /* The pair's item of a stage's detail (stage 03, where the two jobs work beside each other, and stage 06
     once the delivery says what its sessions' commands held). A line that needs its owner's eye is marked as
     a gap is (a session that stopped processes by name or pattern, a warning, a decision lost beside the
     draft job); nothing of it is a gap of the delivery, which the item's own state says. */
  function pairItem(view) {
    const pair = pairView(view);
    if (!pair) return null;
    const criteria = [], folds = [];
    if (pair.processes === "isolated") criteria.push({status: "done", label: T("Every session runs in a process space of its own: it cannot see the other job's processes")});
    if (pair.processes === "by_instruction") criteria.push({status: "skipped",
      label: T("Every session is told in its prompt not to look at or stop processes it did not start: an instruction, not a wall")});
    const read = pair.commands;
    if (read) {
      const counted = {sessions: read.sessions ?? "?", commands: read.commands ?? "?"};
      criteria.push(read.looked.count || read.byName.count || read.byId.count
        ? {status: read.byName.count ? "gap" : "skipped", label: T("Sessions' commands read (sessions: {sessions}, commands: {commands}): listing or inspecting processes: {looked}; stopping processes by name or pattern: {named}; signalling a process id: {own}",
            {...counted, looked: orMore(read.looked.count, read.looked.more), named: orMore(read.byName.count, read.byName.more), own: orMore(read.byId.count, read.byId.more)})}
        // (A clean answer only of what was read: where a record could not be read, or none was, the line is no check mark.)
        : {status: read.unread.length || !read.sessions ? "skipped" : "done",
           label: T("Sessions' commands read (sessions: {sessions}, commands: {commands}): none lists, inspects or signals processes", counted)});
      // What stopped processes by name or pattern stands in the open, a line a session: only that could have
      // reached the other job's processes. The other two kinds are a list the reader opens.
      for (const line of read.byName.lines.slice(0, 10)) criteria.push({status: "gap", label: T("stops by name or pattern") + ": " + line});
      const by = (lines, tag) => lines.map(line => tag + ": " + line);
      const rest = [...by(read.byName.lines.slice(10), T("stops by name or pattern")), ...by(read.byId.lines, T("signals a process id")),
        ...by(read.looked.lines, T("lists or inspects processes"))];
      if (rest.length) folds.push({key: "pair-commands", title: T("The sessions that listed, inspected or signalled processes · {n}", {n: rest.length}), lines: rest.slice(0, 200)});
      for (const line of read.unread.slice(0, 5)) criteria.push({status: "skipped", label: line});
    } else criteria.push(pair.said.commands ? {status: "skipped", label: pair.said.commands}
      : {status: "pending", label: T("Whether a session looked at or touched other processes is read once, when the job delivers")});
    if (pair.reruns) criteria.push({status: "skipped", label: T("Checks that ended by a signal and were run again once: {n}", {n: pair.reruns})});
    if (pair.second) {
      const [mainOriginal, mainCandidate] = pair.second.counts.main, [draftOriginal, draftCandidate] = pair.second.counts.draft;
      // A run of the candidate that only passed at its second start is the one to look at: the first may have been stopped by the other job.
      criteria.push({status: mainCandidate || draftCandidate ? "gap" : "skipped",
        label: T("Runs stopped by a signal and started once more: main job, original {a} / candidate {b}; draft job, original {c} / candidate {d}",
          {a: mainOriginal, b: mainCandidate, c: draftOriginal, d: draftCandidate})});
      if (pair.second.lines.length) folds.push({key: "pair-second", title: T("Runs started a second time · {n}", {n: pair.second.lines.length + pair.second.more}),
        lines: pair.second.lines.slice(0, 200)});
    }
    for (const line of pair.loose.slice(0, 5)) criteria.push({status: "gap", label: T("A session was not isolated as recorded") + ": " + line});
    const lost = pair.beside || pair.said.beside;
    if (pair.beside && !lost.length) criteria.push({status: "done", label: T("No gate decision was lost to time or to instability beside the draft job")});
    if (lost.length) {
      criteria.push({status: "gap", label: T("Gate decisions lost to time or to instability beside the draft job: {n}", {n: lost.length})});
      folds.push({key: "pair-beside", title: T("Lost beside the draft job · {n}", {n: lost.length}), lines: lost.slice(0, 200)});
    }
    for (const warning of pair.warnings.slice(0, 10)) criteria.push({status: "gap", label: warning});
    return item("note", T("Pair on this machine"), pair.processes === "isolated" ? "done" : "skipped", {stays: true, plain: true,
      value: [T("both jobs run on this machine"), pair.processes === "isolated" ? T("processes: each session in a process space of its own")
        : pair.processes === "by_instruction" ? T("processes: kept apart by an instruction in every session's prompt") : ""].filter(Boolean).join(" · "),
      tells: T("This job freezes the contract and verifies; the draft job writes the first implementation on a second copy at low priority and runs no check that declares GPUs. Each job's state, copy and temporary files are private paths"),
      rule: T("Where no scheduler is installed the two jobs of a pair run on this machine. Processes are separated where the machine can give each session a process space of its own; where it cannot, every session of both jobs is told to leave other processes alone, a check that ended by a signal is run again once before it counts, and the commands the sessions ran are read once when the job delivers. That reading is a report and never a gate"),
      criteria, ...(folds.length ? {folds} : {})});
  }

  /* What a delivery says beside its criteria of the code it kept, left out or could have kept, as items of
     stage 06, in the order a reader needs them: what this edition does not include; what its size figures are
     made of; what it holds as the original's, group by group; the pair on this machine; the names between kept
     files and rewritten code (result.carried_joins: only a name that stays missing is a gap); what a next run
     could keep (result.carry_suggestions, result.carry_candidates, each with the text to type); and what the
     delivery lacks against the original (result.lacks: a record for its reader, no gate). None of these but a
     broken join changes the delivery's status, and each stands by itself (``stays``): nothing else says it.
     They report and are no steps, so they carry no word of a step's state (``plain``: a kept capability is not
     "done", and one an edition leaves out is not a step that was "skipped"); the check of the names is judged,
     and says done or with gaps. */
  function deliveryNotes(view) {
    const job = view.job, result = dict(job && job.result), out = [];
    const dropped = droppedView(result);
    // A capability the manifest lists as not in this edition and the job's selection keeps (the event
    // dropped_capability_selected, of the job's first events): said where the page lists what is not in the edition.
    const still = (Array.isArray(job && job.events) ? job.events : []).filter(event => event && Array.isArray(event.codes)
      && event.codes.includes("dropped_capability_selected") && typeof event.message === "string").map(event => event.message.slice(0, 600));
    if (still.length) out.push(item("note", T("Listed as not in this edition, but selected"), "skipped", {stays: true, plain: true, value: still[0],
      tells: T("The selection keeps capabilities that the manifest lists as not in this edition: they are in it, and the job settles them when its freeze ends")}));
    if (dropped) out.push(item("note", T("Not in this edition"), "skipped", {stays: true, plain: true,
      value: [capabilityCount(dropped.rows.length), dropped.files != null ? plural(dropped.files, "file") : "", dropped.tokens != null ? tokenCount(dropped.tokens) : "",
        T("cannot be verified on this machine")].filter(Boolean).join(" · "),
      tells: T("To keep them, write untested=keep or put their paths into carry=."),
      rule: T("Capabilities that nothing on this machine can verify are left out under untested=drop (the default, untested=keep, keeps them as the original's code): no gap of the delivery, like a capability the review deselects, and their tokens are no compression. A capability that kept code imports is never left out, nor is a path under carry="),
      criteria: [...dropped.rows.slice(0, 40).map(row => ({status: "skipped", label: [row.id + " — " + (row.reason || T(KEEP_GROUP_LABELS[row.group])),
          row.when === "before_submit" ? T("left out before Submit") : row.when === "freeze" ? T("left out when the freeze ended") : "",
          row.files != null ? plural(row.files, "file") : "", row.tokens != null ? tokenCount(row.tokens) : ""].filter(Boolean).join(" · ")})),
        ...(dropped.rows.length > 40 ? [{status: "skipped", label: T("+{n} more", {n: dropped.rows.length - 40})}] : [])]}));
    const sizes = sizeFacts(result), parts = sizeParts(result);
    if (sizes.length > 1) out.push(item("note", T("Size, part by part"), "done", {stays: true, plain: true,
      value: sizes.filter(fact => fact.label !== T("Where the tokens went")).map(fact => T("{title}: {status}", {title: fact.label, status: fact.value})).join(" · "),
      rule: T("The rewritten part's figure is the job's own: what authors wrote against the original of it, with the kept files on neither side. The whole repository's figure counts the kept files on both sides. Tokens that went with a capability this edition does not include are no compression"),
      ...(parts.length ? {criteria: parts.map(part => ({status: "done", label: part.text + " — " + part.means}))} : {})}));
    const kept = keptView(result);
    if (kept) out.push(item("note", T("Kept as the original's"), "done", {stays: true, plain: true,
      value: [keptTotals(kept), keptChecked(kept), keptIsNoGap(job) ? T("no gap of the delivery") : ""].filter(Boolean).join(" · "),
      rule: T("The original's files, byte for byte: no author writes them, and neither side of the rewritten part's figure counts them. Kept code is reported here and is no gap of a delivery, whatever it is kept for; a name that a kept file imports from rewritten code and that is gone is one"),
      criteria: [...kept.groups.map(row => ({status: ["chosen", "rule"].includes(row.group) ? "done" : "skipped", label: keptGroupLine(row)})),
        ...(kept.undecided.length ? [{status: "skipped", label: keptUndecided(kept)}] : []),
        ...(kept.loose ? [{status: "skipped", label: T("kept files of no declared capability (a data table, a resource): {n}", {n: kept.loose})}] : []),
        ...(kept.leftOut ? [{status: "skipped", label: T("files the manifest lists to keep that went with capabilities the selection leaves out: {n}", {n: kept.leftOut})
          + (kept.leftOutTokens != null ? " · " + T("{n} tokens", {n: kept.leftOutTokens.toLocaleString("en-US")}) : "")}] : [])]}));
    if (dict(result.pair).place === "here") { const pair = pairItem(view); if (pair) out.push(pair); }
    const joins = joinsItem(result);
    if (joins) out.push(joins);
    const typed = paths => "carry=" + paths.join(",");
    const every = records(result.carry_suggestions).map(entry => ({id: typeof entry.capability === "string" ? entry.capability : "", paths: strings(entry.paths),
      why: codeWords(CARRY_WHY, entry.why), more: amount(entry.more) || 0, criteria: strings(entry.criteria).length}));
    const suggested = every.filter(entry => entry.paths.length);
    // The stop rule's entry for criteria that name no capability (numbers of the project's own benchmark command):
    // it has no path, and was dropped here without a word.
    const pathless = every.filter(entry => !entry.paths.length && !entry.id && entry.criteria).reduce((sum, entry) => sum + entry.criteria, 0);
    if (suggested.length || pathless) out.push(item("note", T("Keep next time"), "skipped", {stays: true, plain: true,
      value: suggested.length ? typed([...new Set(suggested.flatMap(entry => entry.paths))]) : T("no path can be named"),
      tells: T("Add these paths to carry= for the next run: the job could not make this code work rewritten"),
      criteria: [...suggested.slice(0, 20).map(entry => ({status: "skipped", label: [entry.id, entry.why, typed(entry.paths)
          + (entry.more ? " " + T("+{n} more", {n: entry.more}) : "")].filter(Boolean).join(" — ")})),
        ...(pathless ? [{status: "skipped", label: T("{n} failed performance criteria name no capability (numbers of the project's own benchmark command): no path can be named for them", {n: pathless})}] : [])]}));
    const candidates = carryCandidates(result);
    // The list is missing, not empty (result.carry_candidates_unavailable: the rule gave no answer, and why).
    const unlisted = typeof result.carry_candidates_unavailable === "string" ? result.carry_candidates_unavailable : "";
    if (unlisted && !candidates) out.push(item("note", T("Candidates to keep"), "skipped", {stays: true, plain: true,
      value: T("the list could not be made: {why}", {why: unlisted === "time_limit" ? T("the rule did not finish in its time")
        : unlisted === "not_read" ? T("the tree could not be read") : unlisted.slice(0, 80)})}));
    if (candidates) out.push(item("note", T("Candidates to keep"), "skipped", {stays: true, plain: true,
      value: [candidates.rule.length ? T("carry=auto would keep: {what}", {what: candidates.total(candidates.rule)}) : "",
        candidates.other.length ? T("other compiled code: {what}", {what: candidates.total(candidates.other)}) : "",
        candidates.tables.length ? T("data tables: {what}", {what: candidates.total(candidates.tables)}) : ""].filter(Boolean).join(" · "),
      tells: T("Not kept in this run. To keep any of it next time, type the text of its row"),
      rule: T("What carry=auto would keep (device kernel code), the other compiled code and the data tables that are not kept unasked, as far as this delivery does not hold them as the original's: an author rewrote them, or they left with their capability"),
      criteria: [...candidates.rule, ...candidates.other, ...candidates.tables].slice(0, 40).map(row => ({status: "skipped", label: row.text}))}));
    const lacks = lacksView(result);
    if (lacks) out.push(item("note", T("What this delivery lacks against the original"), "skipped", {stays: true, plain: true, value: lacks.value,
      tells: [T("A static record for its reader, made from the two trees: no gate, and no author sees it"), lacks.note].filter(Boolean).join(" · "),
      // The one line that is no reminder: a name the contract names and the delivery does not have.
      ...(lacks.contract ? {criteria: [{status: "gap", label: T("Names the contract names that the delivery does not have: {n}", {n: lacks.contract})}]} : {}),
      ...(lacks.lists.some(list => list.lines.length) ? {folds: lacks.lists.filter(list => list.lines.length).map(list => ({key: "lacks-" + list.field,
        title: [T("{title}: {status}", {title: list.label, status: list.count}), list.means].filter(Boolean).join(" · "), lines: list.lines}))} : {})}));
    return out;
  }
  /* The static check of the names that kept files import from rewritten code, as a delivery says it
     (result.carried_joins): how many kept files and names were read, the names that are missing in the
     delivered code (the first of them, and how many there are), how many an author repaired, and how the check
     stands. A name that stays missing is a gap of the delivery, the one thing of kept code that is. Beside it,
     where a kept source is one a compiler reads, whether the build definitions' compile options differ from
     the original's (compile_options): a hint, since the kept bytes are the original's and what compiles them
     may be an author's. null for a result without the record. */
  const JOIN_STATUS = {passed: "every name read is there", failed: "names are missing", not_checked: "nothing was checked",
    undecided: "not every name could be decided"};
  function joinsItem(result) {
    const joins = result.carried_joins && typeof result.carried_joins === "object" ? result.carried_joins : null;
    if (!joins) return null;
    const missing = records(joins.missing), total = Math.max(amount(joins.missing_total) || 0, missing.length);
    const repaired = Array.isArray(joins.repaired) ? joins.repaired.length : amount(joins.repaired), options = dict(joins.compile_options);
    const part = text => typeof text === "string" && text ? text : "?", marks = list => some(strings(list).map(mark => mark.slice(0, 80)), 8);
    const read = "checked_files" in joins || "missing" in joins;
    // A row that is the selection's doing (left_out: the module is of a capability the selection leaves out) says so.
    const aside = entry => entry.left_out === true ? " (" + T("of a capability the selection leaves out: no author writes it") + ")" : "";
    const criteria = [...missing.slice(0, 20).map(entry => ({status: "gap", label: (typeof entry.name === "string" && entry.name
        ? T("{file} imports {name} from {source}, which no longer defines it", {file: part(entry.carried_file), name: entry.name, source: part(entry.imports_from)})
        : T("{file} imports {source}, which is not there", {file: part(entry.carried_file), source: part(entry.imports_from)})) + aside(entry)})),
      ...(total > 20 ? [{status: "gap", label: T("+{n} more", {n: total - Math.min(20, missing.length)})}] : []),
      // A hint and no gap (the job's own words for it): a comparison of words in the build files both trees hold.
      ...(options.status === "differ" ? [{status: "skipped", label: [T("A hint, no gap") + ": " + T("The build definitions' compile options differ from the original's"),
        strings(options.only_in_original).length ? T("only in the original: {marks}", {marks: marks(options.only_in_original)}) : "",
        strings(options.only_in_delivery).length ? T("only in the delivery: {marks}", {marks: marks(options.only_in_delivery)}) : ""].filter(Boolean).join(" · ")}] : []),
      // How many kept Python files could not be read (the job's count); an earlier form listed sentences.
      ...(amount(joins.not_read) ? [{status: "skipped", label: T("kept Python files that could not be read: {n}", {n: joins.not_read})}] : []),
      ...strings(joins.not_read).slice(0, 5).map(line => ({status: "skipped", label: line.slice(0, 300)}))];
    // Names the check could not decide are neither found nor missing: the item is no gap and not done, and it
    // does not say "no name missing" of names it did not decide (also of a record that still says passed).
    const open = amount(joins.undecided) || 0;
    return item("note", T("Names between kept files and rewritten code"), total ? "gap"
      : !read || joins.status === "not_checked" || amount(joins.checked_files) === 0 || open || joins.status === "undecided" ? "skipped" : "done", {stays: true,
      value: [amount(joins.checked_files) != null ? T("kept files checked: {n}", {n: joins.checked_files}) : "", amount(joins.imports) != null ? T("names read: {n}", {n: joins.imports}) : "",
        !read ? "" : total ? T("names missing in rewritten files: {n}", {n: total})
          : open || joins.status === "undecided" ? T("no name missing among those that could be decided") : T("no name missing"),
        // The names the check could not decide (a module that may bind names in a way it does not follow): neither.
        amount(joins.undecided) ? T("undecided: {n}", {n: joins.undecided}) : "",
        repaired ? T("repaired by an author: {n}", {n: repaired}) : "",
        codeWords(JOIN_STATUS, joins.status === "passed" && open ? "undecided" : joins.status)].filter(Boolean).join(" · "),
      tells: T("The kept files are the same byte for byte and their names were checked; their behavior beside the rewritten code is not verified on this machine"),
      rule: T("Every name a kept file imports from a rewritten file has to exist there. The check reads the plan's import table and imports or runs nothing, so it also reaches code this machine cannot load. It does not see a name used as an attribute, an import built at run time, or how the two behave together. A name that stays missing is a gap of the delivery; a kept file is never changed"),
      ...(criteria.length ? {criteria} : {})});
  }
  // Why the job's stop rule names a path to keep next time (result.carry_suggestions).
  const CARRY_WHY = {preparation_failed_twice: "its preparation failed twice", performance_still_failed: "its performance still failed after the repairs"};
  // What kind of code a candidate to keep is (result.carry_candidates).
  const CARRY_KINDS = {device_kernel: "device kernel code", compiled: "compiled code without device source", processor_kernel: "kernel code for the processor",
    hinted: "under a decorator of a library that may compile kernels", data_table: "a data table"};
  /* What a delivery could have kept as the original's and did not (result.carry_candidates, the conversion's
     list): what carry=auto would keep (``rule``) apart from the other compiled code (``other``: compiled
     extensions without device source, kernels for the processor, files under a decorator the rule only hints
     at) and from the data tables that are not carried unasked (``tables``), each row with its paths, files,
     tokens and kind, whether its capability is not in this edition, and the exact text to type to keep it (its
     ``paths`` are what is typed after carry=). ``total``: the files and tokens of some rows in a line. null for
     a result that lists none. */
  function carryCandidates(result) {
    const gone = new Set((droppedView(result) || {rows: []}).rows.map(row => row.id));
    const found = records(result.carry_candidates).map(entry => {
      const paths = strings(entry.paths), files = amount(entry.files), counted = amount(entry.tokens), rule = entry.by_rule === true;
      const left = strings(entry.capabilities).filter(id => gone.has(id)), cut = amount(entry.paths_left_out);
      return {rule, table: entry.kind === "data_table", files, tokens: counted, text: [some(paths, 3) + (cut ? " " + T("+{n} more paths", {n: cut}) : ""),
        files != null ? plural(files, "file") : "", counted != null ? tokenCount(counted) : "",
        codeWords(CARRY_KINDS, entry.kind), typeof entry.hint === "string" ? entry.hint.slice(0, 200) : "",
        left.length ? T("not in this edition: {names}", {names: some(left, 5)}) : ""].filter(Boolean).join(" · ")
        + " — " + T("to keep it, write {text}", {text: rule ? "carry=auto" : "carry=" + paths.join(",")}), paths};
    }).filter(row => row.paths.length);
    if (!found.length) return null;
    const sum = (rows, key) => rows.every(row => row[key] != null) ? rows.reduce((total, row) => total + row[key], 0) : null;
    const total = rows => {
      const files = sum(rows, "files"), counted = sum(rows, "tokens");
      return [files != null ? plural(files, "file") : "", counted != null ? tokenCount(counted) : ""].filter(Boolean).join(" · ") || String(rows.length);
    };
    return {rule: found.filter(row => row.rule), other: found.filter(row => !row.rule && !row.table), tables: found.filter(row => !row.rule && row.table), total};
  }
  /* What a delivery lacks against the original (result.lacks: a static comparison of the original's selected
     files with the delivered commit, delivery_lacks.shown), list by list, each row in a line: the names the
     contract names that the delivery does not have (first, and the one list that is more than a reminder);
     files with no file at the same path; module paths that can no longer be imported, with where their names
     are now; public names that are defined nowhere and that nothing kept uses; and functions that decide less
     by hardware or platform, which are to be looked at and are no finding; and the original's other files (a
     README, a licence, examples, data, configuration: no source the job rewrites and no test) that the delivery
     has no file for, with how many such files are there and differ (other_files_changed: a count, it names
     none). ``value``: the counts in a sentence
     (the record's own counts: a result lists the first rows of each), or that the comparison gave no answer
     and why, which must not read as "nothing is gone". A row may also be a text, and a list a count alone.
     null for a result without the record. */
  const LACK_REASONS = {time_limit: "the comparison passed its time limit", too_large: "the Python files to read are too large",
    unreadable: "Git could not read the original's or the delivered commit", no_plan: "the plan names no commit of the original or no selected file",
    failed: "the comparison itself failed"};
  const LACK_KINDS = {function: "function", class: "class", constant: "constant", method: "method"};
  const LACK_USERS = {nothing: "nothing else of the original uses it", outside_selection: "only code this run did not select, or tests it did not run, use it",
    carried_files: "a kept file still uses it, and may fail for it"};
  const LACK_STATES = {defined_nowhere: "defined nowhere in the delivery", module_path_gone: "the name is there, and the module path the contract writes is gone"};
  const LACK_MARKERS = {device_string: "device strings", torch_device_api: "the framework's device calls", platform_test: "platform tests",
    vendor_sdk_import: "guarded imports of a vendor's SDK"};
  function lacksView(result) {
    const lacks = result.lacks && typeof result.lacks === "object" && !Array.isArray(result.lacks) ? result.lacks : null;
    if (!lacks) return null;
    if (lacks.status === "not_computed") return {value: T("Not computed: {reason}", {reason: codeWords(LACK_REASONS, lacks.reason) || T(LACK_REASONS.failed)}),
      note: T("nothing is said here of what the delivery lacks"), contract: 0, lists: []};
    const text = value => typeof value === "string" && value ? value.slice(0, 200) : "", names = list => some(strings(list).map(name => name.slice(0, 80)), 8);
    // A row whose shape the page does not know is its texts, joined: nothing of a record is dropped for its shape.
    const plain = entry => typeof entry === "string" ? entry.slice(0, 300)
      : entry && typeof entry === "object" ? Object.values(entry).filter(value => typeof value === "string" && value).join(" · ").slice(0, 300) : "";
    const number = value => typeof value === "number" && Number.isFinite(value) ? String(value) : null;
    const rows = {
      contract_names_gone: entry => text(entry.name) ? [text(entry.path), entry.name, text(strings(entry.contract)[0]), codeWords(LACK_STATES, entry.state)].filter(Boolean).join(" · ") : "",
      module_paths_gone: entry => text(entry.module) ? [entry.module + (text(entry.path) ? " (" + entry.path + ")" : ""),
        ...Object.entries(dict(entry.moved_to)).slice(0, 5).map(([file, moved]) => T("its names are now in {file}: {names}", {file: file.slice(0, 200), names: names(moved)})),
        strings(entry.defined_nowhere).length ? T("defined nowhere: {names}", {names: names(entry.defined_nowhere)}) : "",
        amount(entry.names_omitted) ? T("+{n} more", {n: entry.names_omitted}) : "",
        amount(entry.contract_names) ? T("the contract names {n} names under this path", {n: entry.contract_names}) : ""].filter(Boolean).join(" · ") : "",
      public_names_gone: entry => text(entry.name) ? [text(entry.path), entry.name, codeWords(LACK_KINDS, entry.kind), codeWords(LACK_USERS, entry.used_by)].filter(Boolean).join(" · ") : "",
      hardware_decisions_changed: entry => text(entry.function) ? [text(entry.path), entry.function === "<module>" ? T("statements outside functions") : entry.function,
        number(dict(entry.decisions).original) ? T("decisions {before} → {after}", {before: number(entry.decisions.original), after: number(entry.decisions.delivered) ?? T("no function of that name")}) : "",
        number(dict(entry.file_decisions).original) ? T("the whole file {before} → {after}", {before: number(entry.file_decisions.original), after: number(entry.file_decisions.delivered) ?? "?"}) : "",
        strings(entry.markers).map(marker => codeWords(LACK_MARKERS, marker)).filter(Boolean).join(", ")].filter(Boolean).join(" · ") : ""};
    const counts = dict(lacks.counts), omitted = dict(lacks.omitted);
    const lists = [["contract_names_gone", T("Names the contract names that the delivery does not have"), ""],
      ["files_gone", T("Files with no file at the same path"), amount(lacks.files_gone_tokens) != null ? T("about {tokens} tokens", {tokens: tokens(lacks.files_gone_tokens)}) : ""],
      ["module_paths_gone", T("Module paths that are gone"), T("an import by the old path fails")],
      ["public_names_gone", T("Public names defined nowhere"), T("only those no kept code uses")],
      ["hardware_decisions_changed", T("Functions whose decisions by hardware or platform changed"), T("worth a look, and no finding: a branch that moved to another function or merged with another test counts as fewer")],
      ["other_files_gone", T("Other files of the original that are not in the delivery (documents, licences, examples, data, configuration)"), ""]]
      .map(([field, label, means]) => {
        const held = Array.isArray(lacks[field]) ? lacks[field] : [];
        const lines = held.map(entry => typeof entry === "string" ? plain(entry) : (entry && typeof entry === "object" && rows[field] ? rows[field](entry) : "") || plain(entry)).filter(Boolean).slice(0, 200);
        const count = amount(counts[field]) ?? (Array.isArray(lacks[field]) ? held.length : amount(lacks[field]));
        const rest = amount(omitted[field]) ?? (count != null && count > held.length && Array.isArray(lacks[field]) ? count - held.length : 0);
        return {field, label, means, count, lines: rest && lines.length ? [...lines, T("+{n} more", {n: rest})] : lines};
      }).filter(list => list.count != null && (list.field !== "contract_names_gone" || list.count > 0));
    if (!lists.length) return null;
    const of = field => (lists.find(list => list.field === field) || {count: 0}).count;
    const contract = of("contract_names_gone"), gone = ["files_gone", "module_paths_gone", "public_names_gone", "hardware_decisions_changed"].map(of);
    // What is gone and in no row, in counts (the record's not_listed): said after the note, so that the lists
    // are not read as all that changed.
    const unlisted = dict(lacks.not_listed), count = key => amount(unlisted[key]) || 0;
    const aside = ["used_by_kept_source", "named_by_kept_check", "in_private_modules", "defined_in_another_module"].some(count)
      ? T("Not listed: {source} helper names only the original's own code used, {check} names a kept check's file spells, {hidden} names of private modules, {moved} names now defined in another module",
        {source: count("used_by_kept_source"), check: count("named_by_kept_check"), hidden: count("in_private_modules"), moved: count("defined_in_another_module")}) : "";
    // The original's other files: how many the delivery has no file for, and how many it has that differ.
    const other = of("other_files_gone"), changed = amount(lacks.other_files_changed) || 0;
    const others = [other ? T("other files not in the delivery: {n}", {n: other}) : "",
      changed ? T("other files in the delivery that differ from the original's: {n}", {n: changed}) : ""].filter(Boolean);
    return {contract, lists, note: [typeof lacks.note === "string" ? lacks.note.slice(0, 600) : "",
        others.length && typeof lacks.other_note === "string" ? lacks.other_note.slice(0, 600) : "", aside].filter(Boolean).join(" · "),
      value: [contract || gone.some(Boolean) || others.length ? T("files: {files} · module paths: {modules} · public names: {names} · functions that decide less by hardware or platform: {functions} (worth a look)",
        {files: gone[0], modules: gone[1], names: gone[2], functions: gone[3]})
        : T("the static comparison found no file, module path or public name that is gone"), ...others].join(" · ")};
  }

  /* What a run that delivered has to show for it, as a few facts for the top of the page: its size
     against the original, the behavior checks of the candidate it delivered, and where the copy is.
     Nothing for a run that delivered nothing: its error says what happened. */
  function resultFacts(view) {
    const job = view.job, progress = view.progress || {};
    if (!job || !["succeeded", "completed_with_gaps", "delivered_with_failures"].includes(job.status)) return [];
    // The size: one figure, or the rewritten part's beside the whole repository's with what the tokens are made of (sizeFacts).
    const facts = sizeFacts(job.result || {});
    // The delivered candidate's comparison: a controller job names the candidate it selected, a fixed job delivers its last.
    const selected = ((progress.ledger || {}).candidates || []).find(candidate => candidate.selected), attempts = progress.attempts || [];
    const compared = (selected && selected.verification) || (attempts.length ? attempts[attempts.length - 1].verification : null);
    if (compared && compared.checks) facts.push({label: T("Behavior checks"), value: suiteText(compared)});
    // The selected capabilities that had no valid test when the contract was sealed (the result's
    // untested_capabilities) and that an author rewrote all the same, which nothing of the job verifies. Before,
    // only an event at the seal and a gap among others said it; the top of a finished run said nothing of them.
    const untested = (job.result || {}).untested_capabilities || {};
    const listed = ids => { const names = (Array.isArray(ids) ? ids : []).filter(id => typeof id === "string");
      return [...names.slice(0, 20), names.length > 20 ? T("+{n} more", {n: names.length - 20}) : ""].filter(Boolean).join(", "); };
    if (listed(untested.rewritten)) facts.push({label: T("Rewritten without a valid test"), value: listed(untested.rewritten),
      note: T("an author rewrote them, and no check of the job fails when that code is wrong")});
    // What the delivery holds as the original's, in one fact: how much, group by group why, and how many of the
    // kept capabilities a check verifies (keptView). Before, the top named only the kept capabilities without a
    // valid test, as "carried for want of a valid test": that is wrong of a capability its owner chose to keep
    // or the rule found, and it said nothing of kept code that has its tests.
    const kept = keptView(job.result || {});
    if (kept) facts.push({label: T("Kept as the original's"), value: [keptTotals(kept), keptIsNoGap(job) ? T("no gap of the delivery") : ""].filter(Boolean).join(" · "),
      note: [kept.groups.map(keptGroupLine).join(T("; ")), keptUndecided(kept), keptChecked(kept)].filter(Boolean).join(T("; "))});
    // The capabilities that count as tested by the weaker knockout alone (the result's validated_by_withheld_product):
    // their code is built by the owner's preparation, and their checks fail when that product is withheld.
    const weak = (job.result || {}).validated_by_withheld_product;
    if (listed(weak)) facts.push({label: T("Tested only by withholding the built product"), value: listed(weak),
      note: T("their checks need what the preparation built; nothing shows that they notice a wrong result of it")});
    // What the job's stop rule says to keep next time (the result's carry_suggestions), as the text to type.
    const again = [...new Set(records((job.result || {}).carry_suggestions).flatMap(entry => strings(entry.paths)))];
    if (again.length) facts.push({label: T("Keep next time"), value: "carry=" + again.join(","),
      note: T("the job could not make this code work rewritten")});
    // Where the delivered code lies (the page is told the folder's name, never a path of the machine), and the
    // report of this delivery, which the page itself serves once the job generated it.
    const copy = progress.export || {};
    if (copy.name && copy.status !== "failed")
      facts.push({label: T("Local copy"), value: copy.name, note: T("a folder next to the project's own")});
    if ((progress.report || {}).route === "/report/") facts.push({label: T("Report"), value: T("Open the report"), href: "/report/"});
    return facts;
  }

  /* What a delivery is measured by, each criterion with whether it holds and, where it does not, why:
     "unconfigured" (nothing was configured to check it, so nothing ran) or "" (not shown to hold). The outcome
     is the job's own and stays what it is; the page only stops showing a check nobody configured as loudly as
     one that did not hold. ``gaps``: the gaps of a delivery's acceptance report (job_tools.acceptance.GAPS) the
     criterion stands for. Where it does not hold, the end note and the Outcome item of stage 06 do not say those
     gaps beside it (otherGaps). */
  function outcomeCriteria(view, m) {
    const result = m.result, installation = result.installation || {}, base = (((view.progress || {}).freeze) || {}).baseline || {};
    const criteria = [
      {label: T("Behavior checks passed"), ok: result.verification_status === "checks_passed", why: "",
       gaps: ["current_full_behavior_comparison_missing_or_failed", "original_retained_checks_not_passed"]},
      {label: T("Original baseline ready"), ok: base.status === "ready", why: "", gaps: ["original_coverage_incomplete"]},
      {label: T("Obligation ledger complete"), ok: result.obligations_complete === true, why: "", gaps: ["behavior_obligations_incomplete"]},
      // (``subject``: what the criterion is about, for the sentence that says nothing was configured to check it.)
      {label: T("Installation passed"), subject: T("Installation check"), ok: installation.status === "passed",
       why: installation.status === "not_configured" ? "unconfigured" : "", gaps: ["installation_not_passed"]},
    ];
    // The original tests that a conversion left out of acceptance: a criterion once the job has their record.
    const left = (result.original_checks || {}).summary;
    if (left) criteria.push({label: T("Left-out original tests verified"), ok: left.unverified === 0, why: "", gaps: ["original_checks_not_verified"]});
    // What the delivered candidate's comparison with the original showed: only a job with performance acceptance on has it.
    // A project that declares no performance had none to preserve: that is no criterion, so neither held nor a gap.
    const speed = result.performance;
    // Nor is it a criterion where the delivery says that nothing of what the project declares was owed a measurement
    // (owedNothing: ``gap`` null where nothing was measured; every claim not applicable, or one the job had no way to
    // measure and said so before it was submitted). A comparison that ran is a criterion whatever is said beside it: one
    // that failed is never read as nothing owed. A result from before deliveries said their gap has no such key, and
    // reads as it did.
    // The criterion is named by the gap the result names: what was owed a measurement and got none that decided
    // (performance_not_measured) is not "performance preserved" that fell short, it is performance that was not measured.
    if (speed && speed.status !== "not_declared" && !owedNothing(speed))
      criteria.push({label: speed.gap === "performance_not_measured" ? T("Performance measured") : T("Performance preserved"),
                     ok: speed.status === "passed", why: "", gaps: ["performance_not_preserved", "performance_not_measured"]});
    // The questions the job's controller recorded and nobody settled (the result's unknowns, job_tools.manage.unsettled):
    // a criterion once a delivery lists any, which holds while none of them is blocked.
    const unknowns = (Array.isArray(result.unknowns) ? result.unknowns : []).filter(question => question && typeof question === "object");
    const blocked = unknowns.filter(question => question.status === "blocked").length;
    if (unknowns.length) criteria.push({label: T("No question left blocked"), ok: blocked === 0, why: "", gaps: ["unresolved_unknowns"]});
    // The retained checks the delivered candidate's comparison set aside for the scope: a criterion once the
    // job has a scope baseline, or its result names such a check. Each is a gap, so the delivery has gaps.
    // (A delivery names them under the gap of the original's coverage: job_tools.acceptance, original_coverage_incomplete.)
    const aside = scopeAside(result);
    if (aside.length || scopeBaseline(result.scope_baseline))
      criteria.push({label: T("No retained check set aside for the scope"), ok: aside.length === 0, why: "", gaps: ["original_coverage_incomplete"]});
    return criteria;
  }

  /* The gaps a delivery recorded (result.acceptance.gaps): a controller job's result has the list, a fixed job's
     has none. An entry is a gap's name (job_tools.acceptance.GAPS), as a delivery passes its report on, or an
     object that names it (``gap``), the shape a round's context and a held delivery give a gap. A name is a code
     (CODE), as a claim's reason is (claimLines). ``unread``: the record holds something the page cannot read, so
     the page does not know everything the delivery recorded: an entry of the list that is neither, or gaps that
     are there and are no list (a string, an object keyed by the gap, a number). Gaps that are absent or null, and
     an ``acceptance`` that is no object, are no list. A result is the job's own record, passed on as it is. */
  function recordedGaps(result) {
    const listed = result && result.acceptance ? result.acceptance.gaps : null;
    if (!Array.isArray(listed)) return {names: [], unread: listed != null};
    const code = value => typeof value === "string" && CODE.test(value) ? value : "";
    const read = listed.map(entry => code(entry && typeof entry === "object" ? entry.gap : entry));
    return {names: [...new Set(read.filter(Boolean))], unread: read.some(name => !name)};
  }
  const gapName = name => Object.hasOwn(GAPS, name) ? T(GAPS[name]) : name.replaceAll("_", " ");
  /* What a delivery recorded as a gap beyond the page's criteria (``criteria``: outcomeCriteria), one line each:
     the recorded gaps that no criterion which does not hold stands for, by the page's words for them (twenty at
     most, then how many more, as the page cuts its other lists), and a last line where the record holds
     something the page cannot read, however much of it. The end note says these lines and the Outcome item of
     stage 06 lists them, the same ones. A result without recorded gaps has none; gaps that are there and are no
     list have the last line alone (recordedGaps). */
  function otherGaps(result, criteria) {
    const recorded = recordedGaps(result), stood = new Set(criteria.filter(criterion => !criterion.ok).flatMap(criterion => criterion.gaps));
    const names = recorded.names.filter(name => !stood.has(name));
    return [...names.slice(0, 20).map(gapName), ...(names.length > 20 ? [T("+{n} more", {n: names.length - 20})] : []),
      ...(recorded.unread ? [T("Something recorded in a form the page cannot read")] : [])];
  }

  /* Of a job that completed with gaps: whether its gaps are only checks nobody configured (``quiet``), and the
     sentence that says so. null for every other job, and for one whose criteria all hold and whose result
     records no gap.
     The criteria are the page's own list, and a delivery may have recorded a gap that none of them stands for
     (the owner's preparation recipes failed beside the delivered candidate, an unstable observation, …). Before,
     such a delivery read "Nothing failed", drawn lighter, where its one criterion that did not hold was an
     unconfigured check, and had no note where every criterion held. Where the result names its gaps, the note
     is quiet only if an unconfigured criterion accounts for every one of them; any other gap is said, in the
     page's words for it, after the criteria that do not hold (otherGaps). A gap that a criterion which does not
     hold stands for is not said beside it (nor is the gap of an unconfigured check, which is not what fell
     short). A record of gaps that holds something the page cannot read (recordedGaps: an entry of the list, or
     gaps that are no list) is never quiet: the rule does not err toward "nothing failed". A result without
     recorded gaps is read by the criteria alone. */
  function endNote(view) {
    const job = view.job;
    if (!job || job.status !== "completed_with_gaps" || !view.model) return null;
    const criteria = outcomeCriteria(view, model(view)), unmet = criteria.filter(criterion => !criterion.ok);
    const other = otherGaps(job.result, criteria);
    if (!unmet.length && !other.length) return null;
    const idle = unmet.filter(criterion => criterion.why === "unconfigured"), short = unmet.filter(criterion => criterion.why !== "unconfigured");
    const names = (rows, subject) => rows.map(criterion => (subject && criterion.subject) || criterion.label).join(T(", "));
    if (!short.length && !other.length)
      return {quiet: true, text: T("Nothing failed. Not checked, because nothing is configured for it: {names}.", {names: names(idle, true)})};
    // A gap's words say what is missing ("… not passed"), a criterion's what should hold: each in a sentence of its own.
    return {quiet: false, text: [short.length ? T("Acceptance criteria not confirmed: {names}.", {names: names(short)}) : "",
      other.length ? T("Recorded by the delivery as a gap: {names}.", {names: other.join(T(", "))}) : ""].filter(Boolean).join(" ")};
  }

  function stageFlow(view, m, index) {
    const out = stageItems(view, m, index);
    if (m.states[index] === "paused") out.now = pauseText(m.job);  // what it waits for, not what it last did
    // A pair whose two jobs run on this machine says so in the stage they work beside each other in, from the
    // job's first events on (pairItem); stage 06 says it again with what the delivery found.
    const beside = m.stages[index].id === "freeze" ? pairItem(view) : null;
    if (beside) out.items.push(beside);
    // That the job's worker runs elsewhere than the machine that answers (the status answer's executor.worker:
    // execution._status), in the stage the job is in, with how old its heartbeat was when the status was read.
    // The page is given the age alone (run_dashboard._job_view): which machine it is stays with the owner's own
    // status, and nothing here shows a name. Before, a job whose worker ran in another container or on a compute
    // node read here like any other, and nothing said that what the page shows is a heartbeat's word.
    const worker = m.job && m.job.executor && m.job.executor.worker;
    if (worker && typeof worker === "object" && m.states[index] === "active")
      out.items.push(item("note", T("Worker on another machine"), "active",
        {value: Number.isFinite(worker.heartbeat_age_seconds)
          ? T("heartbeat {n} s ago", {n: Math.max(0, Math.round(worker.heartbeat_age_seconds))}) : T("heartbeat age not known"),
         rule: T("The machine that serves this page does not run the job's worker. It takes the worker to be alive by the heartbeat the worker writes into the job's state, and shows what that state held when it was read")}));
    const ledger = (view.progress || {}).ledger;
    if (ledger && m.job) {
      ledgerFlow(out, ledger, m, index, (view.progress || {}).limits || {}, jobStrategy(view));
      resultItems(out, view, m, index);
    }
    return out;
  }

  /* What a controller job's freeze and comparison tools returned beyond their records (plan S7) and
     where the job stands against delivery as its newest round's context said it, each in the stage it is
     about: in 03 the freeze's steps and leaf test policy, the baseline's usability and the caps the
     seal found; in 06 the delivery the job could make now and the caps on it. A fixed job has none of
     these, and its page is what it was. */
  function resultItems(out, view, m, index) {
    const stage = m.stages[index].id, progress = view.progress || {}, freeze = progress.freeze || {};
    const ledger = progress.ledger || {};
    if (stage === "freeze") {
      const workspace = freeze.workspace;
      if (workspace) out.chips = [...(out.chips || []),
        // A note of the audit that the page has words for (REASONS: build_shell_missing, knockout_units_missing) is said in
        // them; every other by its code.
        [T("Readiness audit"), [enumWord(workspace.readiness) || "—", ...(workspace.readiness_issues || [])
          .map(code => Object.hasOwn(REASONS, code) ? T(REASONS[code]) : code)].join(" · ")],
        [T("Freeze steps"), (workspace.freeze_steps || []).map(toolTitle).join(" → ") || "—"],
        [T("Leaf test policy"), policyText(workspace.leaf_test_policy)]];
      const usable = freeze.usability;
      if (usable) out.items.push(item("gate", T("A usable oracle"), usable.usable === true ? "done" : usable.usable === false ? "failed" : "skipped",
        {value: [usable.usable === true ? T("usable") : usable.usable === false ? T("not usable") : T("not judged under a diagnostic contract"),
          (usable.leaves_without_valid_test || []).length ? T("without a valid test: {ids}", {ids: usable.leaves_without_valid_test.join(", ")}) : "",
          usable.knockouts_not_evaluated ? T("{n} knockouts not evaluated", {n: usable.knockouts_not_evaluated}) : "",
          usable.docstring_example_cases ? T("{n} docstring example cases pinned", {n: usable.docstring_example_cases}) : "",
          // Files of the original a capture could not measure into its fingerprint: said, with what follows from it.
          usable.unmeasured ? T("{n} files of the original not measured into the fingerprint", {n: usable.unmeasured}) : "",
          usable.recapture_after_preparation ? T("captured again after a preparation") : ""].filter(Boolean).join(" · "),
         rule: T("The newest capture's verdict: a baseline the seal keeps is safe and has no problem that leaves it no oracle"),
         ...((usable.problems || []).length ? {criteria: usable.problems.map(problem => ({label: problem, status: "failed"}))
           .concat(usable.problems_total > usable.problems.length ? [{label: T("+{n} more", {n: usable.problems_total - usable.problems.length}), status: "failed"}] : [])} : {})}));
      // The job's scope baseline, where its selection removes source: from the job's record, so also while the
      // run that found too much holds the job for its owner.
      const scoped = scopeBaselineItem(freeze.scope_baseline);
      if (scoped) out.items.push(scoped);
      if (freeze.caps) out.items.push(capsItem(T("Caps certain at the seal"), freeze.caps));
    }
    if (stage === "deliver") {
      // The newest round's context, made when that round began: its calls (and a delegation) may have moved the job since.
      const now = ledger.acceptance;
      if (now && !m.terminal) out.items.push(item("gate", T("A delivery as round {n} began", {n: now.round}),
        now.status === "succeeded" ? "done" : now.status === "delivered_with_failures" ? "failed" : "gap",
        {value: [now.status === "blocked" ? T("nothing deliverable") : JOB_STATUS[now.status] ? T(JOB_STATUS[now.status]) : enumWord(now.status),
          now.best_reachable ? T("best reachable: yes") : T("best reachable: no"), now.reason || ""].filter(Boolean).join(" · "),
         rule: T("What a delivery would have given when the newest round began, as its context said before that round's calls ran; each gap says whether a tool of the job could still close it"),
         criteria: (now.gaps || []).map(gap => ({label: gapText(gap),
           status: gap.failed ? "failed" : gap.closable === false || gap.by_delivery ? "skipped" : "gap"}))}));
      const caps = ledger.caps || freeze.caps;
      if (caps && caps.length) out.items.push(capsItem(T("Caps on the delivery"), caps));
    }
  }

  // The caps of a delivery's status: each a gap no tool can close, with why and what it is about.
  function capsItem(label, caps) {
    return item("gate", label, caps.length ? "gap" : "done", {value: caps.length ? T("at best completed with gaps") : T("none"),
      rule: T("A cap keeps the delivery at completed with gaps at best: no tool of the job can close it"),
      ...(caps.length ? {criteria: caps.map(cap => ({label: capText(cap), status: "skipped"}))} : {})});
  }
  function capText(cap) {
    const about = [...(cap.checks || []), ...(cap.steps || []), ...(cap.capabilities || []), ...(cap.issues || [])];
    // (a reason that only repeats its gap is left out: "left-out original tests not verified — original tests unverified")
    return [GAPS[cap.gap] ? T(GAPS[cap.gap]) : String(cap.gap || "?").replaceAll("_", " "),
      cap.reason === "original_tests_unverified" ? "" : String(enumWord(cap.reason)).replaceAll("_", " "),
      about.length ? about.slice(0, 8).join(", ") + (about.length > 8 ? ", …" : "") : "",
      cap.tests != null ? T("{n} tests", {n: cap.tests}) : "", cap.cases != null ? T("{n} cases", {n: cap.cases}) : "",
      ...(cap.problems || []).slice(0, 2)].filter(Boolean).join(" — ");
  }
  /* A long freeze step that reports how far it has come (job.step_progress, while it runs): a
     capture's checks, then its knockouts with the leaves done (on a compute node only how many
     leaves), then its scope baseline where the job makes one; a design, with its stage and round
     where it names them and the knockouts of its trial while they run. "" without one. */
  // A design's stage in words; one the page does not know is shown as it is named.
  const DESIGN_STAGES = {designers: () => T("designer sessions"), trial: () => T("trial"), review: () => T("review"),
    final_trial: () => T("final trial"), exclusion_review: () => T("exclusion review")};
  const designStage = stage => Object.hasOwn(DESIGN_STAGES, stage) ? DESIGN_STAGES[stage]() : String(stage).replaceAll("_", " ");
  function stepText(progress) {
    if (!progress || !progress.tool) return "";
    const knocked = progress.knockouts, onNode = knocked && knocked.place === "compute_node";
    const knockouts = !knocked || knocked.leaves == null ? "" : onNode ? T("knockouts of {leaves} leaves on a compute node", {leaves: knocked.leaves})
      : T("knockouts, {done} of {leaves} leaves", {done: knocked.leaves_done ?? 0, leaves: knocked.leaves});
    if (progress.tool === "capture_baseline") return progress.stage === "knockouts" && knockouts
      ? T("Capturing the baseline: {what}.", {what: knockouts})
      // After its checks and its knockouts (job_tools.freeze._scope_run_in): the tree is built and prepared, the
      // retained checks run in it, what failed there runs again there, and what failed both times runs once on
      // the unchanged original.
      : progress.stage === "scope_baseline" ? T("Capturing the baseline: the scope baseline (the retained checks, run on the original without what the selection removes).")
      : T("Capturing the baseline: checks.");
    if (progress.tool === "compare_behavior") {
      // A comparison counts its checks: those whose result stands, of how many, and how many may run beside each
      // other now (the ones its baseline marked as safe, in private copies; the others in the tree, one at a time).
      const checks = progress.checks;
      if (!checks || checks.total == null) return "";
      if (checks.place === "compute_node") return T("Comparing with the original: {total} checks on a compute node.", {total: checks.total});
      const counted = {done: Math.min(checks.done ?? 0, checks.total), total: checks.total, n: checks.at_once};
      return checks.at_once > 1 ? T("Comparing with the original: {done} of {total} checks done, up to {n} at once.", counted)
        : T("Comparing with the original: {done} of {total} checks done, one at a time.", counted);
    }
    if (progress.tool === "design_leaf_tests") {
      // A design that names no stage of its own says "design": the step itself, with the knockouts of a trial that runs.
      const named = progress.stage && progress.stage !== "design" ? designStage(progress.stage) : "";
      const stage = named ? named + (knockouts ? " (" + knockouts + ")" : "") : knockouts;
      if (!stage) return progress.round != null ? T("Designing tests, round {n}.", {n: progress.round}) : T("Designing tests.");
      return progress.round != null ? T("Designing tests: {stage}, round {n}.", {stage, n: progress.round}) : T("Designing tests: {stage}.", {stage});
    }
    return "";
  }
  function policyText(policy) {
    if (!policy) return T("none: no test design");
    return [policy.design ? T("design on") : T("design off"),
      policy.strict ? T("strict") : "", policy.knockout_scope ? T("knockouts: {scope}", {scope: String(policy.knockout_scope).replaceAll("_", " ")}) : "",
      policy.scenarios ? T("scenarios: {which}", {which: String(policy.scenarios).replaceAll("_", " ")}) : ""].filter(Boolean).join(" · ");
  }

  /* A controller job's run ledger. Its candidates replace the attempt rounds of stages 04 and 05; the
     state head joins stages 03 and 05, the controller's rounds stage 05, the deliveries its require
     held back stage 06; and where the job is, the operations that have not ended and what waits for
     the owner are listed. Fixed jobs have no ledger. ``strategy``: the job's (jobStrategy), for who took
     a step that no agent chose. */
  function ledgerFlow(out, ledger, m, index, limits = {}, strategy) {
    const stage = m.stages[index].id, head = ledger.head || {}, selected = head.selected;
    // A delivery that selected the current candidate itself says so (decision 28): no candidate was selected.
    const byDelivery = Boolean(selected && selected.id && selected.by === "deliver");
    const chosen = () => [T("Selected candidate"), [selected.id, byDelivery ? T("selected by the delivery") : "", reasonName(selected.reason, holdsPerformance(limits))]
      .filter(Boolean).join(" · ")];
    if (out.rounds && ledger.candidates.length) {
      out.candidates = ledger.candidates;
      out.selectedBy = byDelivery ? "deliver" : null;
      out.rounds = null;
      // The reason is the controller's own words, or the policy's reason code when the job took the advised step.
      if (selected && selected.id) out.chips = [...(out.chips || []), chosen()];
    }
    if (stage === "verify") verifyGates(out, ledger, m.states[index], limits);
    if (stage === "verify" && ledger.rounds.length) out.controller = ledger.rounds;
    // Parallel mode: the first implementation by layer, and every parallel group with a row for each request; while
    // one runs, the stage says what its authors are doing (its newest event may be of an earlier step).
    if (stage === "rewrite" && (ledger.layers || []).length) out.items.push(layersItem(ledger.layers, ledger.first_in_groups === true));
    if (stage === "rewrite" && (ledger.groups || []).length) out.groups = ledger.groups;
    const live = stage === "rewrite" && m.states[index] !== "paused" ? (ledger.groups || []).filter(group => group.status === "running").pop() : null;
    if (live) {
      const states = (live.requests || []).map(row => row.state), counted = state => states.filter(value => value === state).length;
      out.now = [T("Parallel group {id} ({kind})", {id: live.id || "?", kind: groupKind(live.kind)}), T("{n} writing", {n: counted("running")}),
        counted("waiting") ? T("{n} not started yet", {n: counted("waiting")}) : "", counted("ended") ? T("{n} ended", {n: counted("ended")}) : ""]
        .filter(Boolean).join(" · ");
    }
    if (stage === "deliver") {
      if (byDelivery) out.chips = [...(out.chips || []), [T("Selected candidate"), selected.id + " · "
        + T("selected by the delivery itself, as no candidate was selected")]];
      heldDeliveries(out, ledger.held || [], strategy);
    }
    if (stage === "freeze" || stage === "verify") {
      out.chips = [...(out.chips || []), [T("Contract"), head.requirements_contract && head.requirements_contract !== head.contract
        ? T("{contract} · requirements {requirements}", {contract: head.contract, requirements: head.requirements_contract}) : head.contract || "—"],
        [T("Owner revision"), head.owner_revision || "—"],
        [T("Environment revisions"), T("candidate {candidate} · original {original}",
          {candidate: head.environment_revision ?? 0, original: head.original_environment_revision ?? 0})]];
    }
    if (index !== m.current) return;
    for (const op of ledger.operations) out.items.push(item("step", T("Operation {id}: {tool}", {id: op.id || "?", tool: toolTitle(op.tool)}),
      op.status === "running" ? "active" : "gap", {value: [enumWord(op.status), op.background ? T("background") : "", callerName(op.caller, strategy)].filter(Boolean).join(" · "),
        rule: T("Started and not ended: running while its worker lives, interrupted once that stopped; nothing is known of what an interrupted operation did")}));
    for (const question of ledger.questions) out.items.push(item("step", T("Question {id}", {id: question.id || "?"}),
      question.waiting ? "paused" : "pending", {value: question.question || "",
        rule: T("Not answered yet: answer it with nanolize job-answer; an answer is guidance, never a pass")}));
    for (const revision of ledger.revisions) out.items.push(item("step", T("Revision request {id}", {id: revision.id || "?"}),
      revision.waiting ? "paused" : "pending", {value: revision.reason || "",
        rule: T("Proposed, not granted: only the owner authorizes it, with nanolize job-authorize")}));
    for (const flag of ledger.flagged_checks || []) out.items.push(item("step", T("Flagged check {id}", {id: flag.check || "?"}),
      "gap", {value: [flag.reason || "", (flag.evidence || []).length ? T("evidence {ids}", {ids: flag.evidence.join(", ")}) : ""].filter(Boolean).join(" · "),
        rule: T("The controller suspects this check of over-constraining the rewrite: it changes no verdict, and only the owner can act on it")}));
  }

  /* The deliveries deliver(require) held back (run_dashboard._held), newest first: what each required,
     the status it would have had, and every gap of its acceptance report with whether the evidence
     shows a failure and whether a tool of the job can still close it. Only the newest few are shown whole.
     ``strategy``: the job's (jobStrategy), for a delivery that no round asked for. */
  function heldDeliveries(out, held, strategy) {
    const shown = held.slice(-3).reverse();
    for (const delivery of shown) {
      const status = delivery.status && JOB_STATUS[delivery.status] ? T(JOB_STATUS[delivery.status]) : enumWord(delivery.status) || "?";
      out.items.push(item("gate", T("Delivery held back: require {require}", {require: enumWord(delivery.require) || "?"}), "gap", {
        value: [T("would be {status}", {status}), delivery.round != null ? T("round {n}", {n: delivery.round}) : callerName(delivery.caller, strategy),
          delivery.id || ""].filter(Boolean).join(" · "),
        rule: [REQUIRE[delivery.require] ? T(REQUIRE[delivery.require]) : "",
          T("Not delivered and nothing changed: the delivery acceptance report fell short of what the call required. Each gap says whether a tool of the job can still close it.")]
          .filter(Boolean).join(" — "),
        criteria: (delivery.gaps || []).map(gap => ({label: gapText(gap),
          status: gap.failed ? "failed" : gap.closable === false ? "skipped" : "gap"}))}));
    }
    if (held.length > shown.length) out.items.push(item("note", T("{n} earlier deliveries held back", {n: held.length - shown.length}), "gap"));
  }

  // A question nobody settled, as a delivery's result lists it (job_tools.manage.unsettled): its id and status, the
  // question, what blocks it, and the capabilities and artifacts it names.
  function unknownText(question) {
    const list = value => (Array.isArray(value) ? value : []).filter(entry => typeof entry === "string");
    return [[question.id || "?", enumWord(question.status)].filter(Boolean).join(" · "), question.question || "",
      question.blocker ? T("blocked by: {why}", {why: question.blocker}) : "",
      list(question.capabilities).length ? T("capabilities {ids}", {ids: list(question.capabilities).join(", ")}) : "",
      list(question.evidence).length ? T("evidence {ids}", {ids: list(question.evidence).join(", ")}) : ""].filter(Boolean).join(" — ");
  }

  // A gap of a delivery acceptance report: what it is, whether it is a failure or can still be closed, and what its detail adds.
  function gapText(gap) {
    const name = GAPS[gap.gap] ? T(GAPS[gap.gap]) : String(gap.gap || "?").replaceAll("_", " ");
    // by_delivery: nothing is selected, and a controller job's delivery selects the current candidate itself (run_dashboard).
    const how = gap.failed ? (gap.closable === false ? T("an observed failure no repair is left for") : T("an observed failure"))
      : gap.by_delivery ? T("the delivery selects the current candidate itself")
      : gap.closable === true ? T("a tool can still close it") : gap.closable === false ? T("no tool of the job can close it") : "";
    return [name, how, (gap.excluded || []).length ? T("excluded by the owner: {ids}", {ids: gap.excluded.join(", ")}) : "",
      (gap.no_gpu || []).length ? T("their batch got no GPU: {ids}", {ids: gap.no_gpu.join(", ")}) : "",
      gap.stale ? T("stale baseline: {why}", {why: gap.stale}) : ""].filter(Boolean).join(" — ");
  }

  /* A controller job adopts no decision of the fixed pipeline (no repair.json), and runs the owner's
     delivery checks and the installation check only when its controller calls them. Its verification
     gates therefore read what the ledger holds for the current candidate; left as they were, they
     would say "Waiting" for good, also on a delivered job. The fixed pipeline's "Next action" has no
     counterpart: the Controller item below it says what was chosen. */
  function verifyGates(out, ledger, state, limits) {
    const candidate = ledger.candidates.find(c => c.current) || null, live = state === "active";
    const set = (key, status, value) => {
      const found = out.items.find(entry => entry.key === key);
      if (found) { found.status = status; if (value !== undefined) found.value = value; }
    };
    out.items = out.items.filter(entry => entry.key !== "next-action");
    if (!candidate) return;
    const checks = candidate.delivery_checks, install = candidate.installation;
    // A job whose owner configured no delivery check has none, whatever a run of named checks left on record.
    if (limits.candidate_checks_configured === false) set("owner-checks", "skipped", T("none configured"));
    else if (checks) set("owner-checks", checks === "passed" ? "done" : checks === "failed" ? "failed" : "gap", enumWord(checks));
    else if (!limits.candidate_checks_configured) set("owner-checks", "skipped");
    if (install) set("installation", install === "passed" ? "done" : install === "not_configured" ? "gap" : "failed",
      install === "not_configured" ? T("not configured") : enumWord(install));
    else if (!limits.installation_configured) set("installation", "skipped", T("not configured"));
    const verified = candidate.verification, reused = (candidate.reused_evidence || {}).verification;
    // The current code's full comparison observed on another candidate with the same content (decision 26): no
    // comparison ran on this one, and its newest round has no record of one.
    if (reused && verified && verified.scope === "full") set("full-suite", suiteStatus(verified),
      T("{evidence} · reused from {id}", {evidence: suiteText(verified), id: reused.candidate || "?"}));
    // A controller compares in full whenever it likes: no screen on record is then no step still to come.
    const screen = out.items.find(entry => entry.key === "screen");
    if (screen && ["pending", "active"].includes(screen.status) && verified && verified.scope === "full") set("screen", "skipped", T("the full suite ran directly"));
    // The newest comparison of this candidate with the original on the performance benchmarks, when one was made.
    if (candidate.performance) set("performance", performanceStatus(candidate.performance), performanceText(candidate.performance, true));
    if (candidate.accepted === true) set("acceptance", "done", T("accepted"));
    else if (candidate.accepted === false) set("acceptance", live && verified && verified.scope !== "full" ? "pending" : "failed",
      verified && verified.checks.failed ? plural(verified.checks.failed, "failed check") : T("not accepted"));
  }

  function stageItems(view, m, index) {
    const stage = m.stages[index], state = m.states[index];
    const progress = view.progress || {}, freeze = progress.freeze || {}, limits = progress.limits || {};
    const attempts = progress.attempts || [];
    const last = attempts.length ? attempts[attempts.length - 1] : null;
    const phase = livePhase(m);
    const failedHere = state === "failed" || state === "stopped";
    // An unfinished item is running while its stage is; when the stage stopped, only the first one is blamed.
    let blamed = false;
    const later = (done, running) => done ? "done" : state === "active" && running ? "active"
      : failedHere ? (blamed ? "notrun" : (blamed = true, state)) : "pending";
    const out = {now: "", items: [], rounds: null, chips: null, embed: false, notes: [], actions: []};
    // Whether the job's owner turned performance acceptance on: the page then has its gate, its counter
    // and a column for it. A job without it has none of them and reads as it always did.
    // So does, but for one sentence, a job whose project declares no performance (holdsPerformance): `held` is
    // false for it, so it has no budget and no counter of performance repairs, no column, and the priorities of
    // a job without the option. Its gate in stage 05 and its item in stage 06 say why, and that is all.
    const timed = Boolean(limits.performance), held = holdsPerformance(limits);
    if (held) out.performance = true;
    const stageEvents = m.events.filter((e, position) => m.event_stages[position] === index);
    const latest = stageEvents.length ? stageEvents[stageEvents.length - 1].message || "" : "";
    if (stage.id === "discover") {
      const recorded = view.stages.discover;
      out.now = recorded.summary || (state === "active" ? T("The host agent is mapping the repository.") : T("Waiting for the host agent."));
      const steps = recorded.steps || [];
      const byId = Object.fromEntries(steps.filter(s => s.id).map(s => [s.id, s]));
      for (const def of DISCOVER_STEPS) {
        const got = byId[def.id];
        const status = got ? got.status : state === "done" ? (def.optional ? "skipped" : "unknown") : "pending";
        // The agent's own wording is shown only when it differs from the canonical label in either language.
        const reported = got ? got.label || "" : "";
        out.items.push(item(def.kind, T(def.label), status, {rule: T(def.rule),
          value: reported && reported !== def.label && reported !== T(def.label) ? reported : def.optional && !got ? T("optional") : ""}));
      }
      for (const s of steps.filter(s => !DISCOVER_STEPS.some(d => d.id === s.id)))
        out.items.push(item("step", s.label, s.status, {value: T("reported by the agent")}));
      out.chips = (recorded.metrics || []).map(row => [row.label, row.value]);
      return out;
    }
    if (stage.id === "scope") {
      const review = view.review, recorded = view.stages.scope, job = m.job, selection = view.selection || {};
      const ready = Boolean(review && review.status === "ready"), down = Boolean(review && REVIEW_DOWN.has(review.status));
      out.now = job ? T("Selection submitted; the job owns the rest of the run.")
        : down ? T("The selection service is {status}; restart the review to choose a scope.", {status: enumWord(review.status)})
        : recorded.summary || (ready ? T("Choose capabilities below, then press Submit & start.") : T("The selection page starts after discovery."));
      out.items.push(item("step", T("Selection service"), review && (ready || job) ? "done" : down ? "failed" : "pending",
        {value: review ? (review.public ? T("public link") : T("local")) + " · " + (ready ? T("serving") : enumWord(review.status)) : "",
         rule: T("Owner-configured runner, checks and limits; this page can only send a scope selection")}));
      const excluded = selection.excluded || [];
      out.items.push(item("step", T("Choose capabilities"), job ? "done" : ready ? "active" : "pending",
        // The frozen plan's count also removes children and dependents of what the user excluded.
        {value: job ? (selection.total !== undefined ? T("{kept} of {total} kept", {total: selection.total,
          kept: selection.kept ?? selection.total - excluded.length}) : T("submitted")) : ready ? T("in the panel below") : ""}));
      out.items.push(item("gate", T("Submit checks"), job ? "done" : "pending",
        {rule: T("Schema-3 selection; manifest and operation contract must match; readiness re-audited for this scope; each submission creates at most one job and retrying the same submission reuses it")}));
      // The scope check: the job's own, of the selection it was submitted with, once there is a job; before
      // that the review's, of the selection it opened with. A review that asked for none has neither.
      const submitted = job && (view.progress || {}).scope_check, opened = review && review.scope_check;
      if (submitted || opened) out.items.push(scopeCheckItem(submitted || opened, Boolean(submitted)));
      out.items.push(item("step", T("Job queued"), job ? "done" : "pending", {value: job ? "job " + job.job_id.slice(0, 8) : ""}));
      if (job) {
        out.chips = [];
        if (selection.retain_percent != null) out.chips.push([T("Size target"), T("{percent}% · advisory", {percent: selection.retain_percent})]);
        out.chips.push([T("Excluded"), excluded.length ? excluded.map(e => e.label).join(", ") : T("none")]);
        // The server lists at most 50 names and sends the total, so a long list is never cut silently.
        const names = (rows = [], total) => [...rows.map(e => e.label), total > rows.length ? T("+{n} more", {n: total - rows.length}) : ""]
          .filter(Boolean).join(", ");
        const implied = names(selection.also_removed, selection.also_removed_total);
        if (implied) out.chips.push([T("Also removed"), implied]);
        const beyond = names(selection.beyond_core, selection.beyond_core_total);
        if (beyond) out.chips.push([T("Added beyond the core preset"), beyond]);
      }
      out.embed = ready && !job;
      return out;
    }
    const job = m.job;
    if (!job) { out.now = T("Starts after Submit."); return out; }
    if (stage.id === "freeze") {
      const prep = freeze.prepare, ready = freeze.readiness, base = freeze.baseline, auth = freeze.authoring;
      // execution-readiness.json is first written at submit; only reaching the baseline proves the job's own re-audit.
      const audited = Boolean(base) || m.events.some(event => event.phase === "baseline");
      const checks = base ? base.checks : {};
      out.now = state === "done" ? T("Original behavior and the contract are frozen.")
        : job.interrupted === "freeze" ? endedText(job) : stepText(job.step_progress) || latest || T("Freezing the original.");
      // A job that an earlier version ran: this page words its records as this version does, so it says so first.
      if (progress.earlier_version) out.items.push(item("note", T("Run by an earlier version of nanolize"), "gap",
        {rule: T("That version wrote test facts for its author and lent original source under another rule; what this page says of the author and of the freeze steps is this version's wording, not that job's")}));
      out.items.push(item("step", T("Isolated worktree"), later(freeze.worktree, true), {value: T("branch {name}", {name: job.branch || ""}),
        rule: T("New Git worktree at the reviewed commit; the original checkout is never edited")}));
      // A job that runs the preparation only for configured recipes (a controller job) leaves no record without them.
      out.items.push(item("gate", T("Owner prepare checks"), !limits.prepare_configured && !prep && freeze.worktree ? "skipped"
        : later(prep && prep.passed, phase === "preparing"),
        {value: limits.prepare_configured ? (prep ? (prep.passed ? T("{checks} passed", {checks: plural(prep.count, "check")}) : T("{checks} — failed", {checks: plural(prep.count, "check")})) : "") : T("none configured"),
         rule: T("Must pass and must not change original source, frozen inputs or the revision")}));
      out.items.push(item("gate", T("Plan unchanged"), later(audited, phase === "preparing" && Boolean(prep)),
        {rule: T("Recomputed plan keeps the reviewed manifest hash and source + configuration token inventory")}));
      out.items.push(item("gate", T("Execution readiness"), later(audited, phase === "preparing" && Boolean(prep)),
        {value: ready ? T("{covered}/{selected} selected leaves covered · {outputs}", {covered: ready.covered_source_leaves, selected: ready.selected_source_leaves,
            outputs: plural(ready.output_contract_checks, "output comparison")}) + (ready.mixed_checks ? T(" · {n} mixed", {n: ready.mixed_checks}) : "") : "",
         rule: T("Each selected source leaf has a direct check; ≥1 output comparison; mixed checks adapted")}));
      // "unverified" also covers unstable output or flaky checks that do not stop the job: a gap. It
      // failed only when the job stopped here before building the authoring workspace.
      out.items.push(item("gate", T("Original baseline"), base ? (base.status === "ready" ? "done" : failedHere && !auth ? later(false, false) : "gap")
        : later(false, phase === "baseline"),
        {value: base ? T("{passed} passed · {skipped} retired or not run · {groups}", {passed: checks.passed, skipped: checks.not_run, groups: plural(base.total, "group")})
          + (checks.failed ? " · " + T("{n} failed", {n: checks.failed}) : "") : "",
         rule: T("Every usable retained check passes on the unchanged original; a failed baseline is kept, never recaptured")}));
      // The test design that runs between the baseline and the coverage gate: what it kept and, by how
      // they ended, the attempts that gave nothing to review. Without them a design in which every
      // designer session failed reads as one that had nothing to do; the event that says so scrolls away.
      const design = freeze.designed_tests;
      const designParts = record => {
        const lost = Object.entries(record.lost || {}), gone = lost.reduce((sum, [, count]) => sum + count, 0);
        const parts = [record.accepted ? T("{tests} accepted for {leaves}", {tests: plural(record.accepted, "test"),
          leaves: record.leaves === 1 ? T("1 leaf") : T("{n} leaves", {n: record.leaves})}) : T("no test accepted")];
        if (record.rejected) parts.push(T("{n} rejected", {n: record.rejected}));
        if (record.pinned) parts.push(T("{n} pinned: passing also with the leaf knocked out", {n: record.pinned}));
        if (record.finished) parts.push(T("{n} unanswered sessions finished from their files", {n: record.finished}));
        // The refused files that no designer was asked to correct: what they checked is checked by nothing,
        // which "rejected" alone does not say. And the scenario functions taken out of accepted files.
        if (record.unrevised) parts.push(T("{n} refused files not given back to a designer ({cases} tests and scenario functions)",
          {n: record.unrevised, cases: record.unrevised_cases || 0}));
        if (record.cut) parts.push(T("{n} scenario functions taken out before the run", {n: record.cut}));
        // How an attempt ended is said in the page's words where it has them (REASONS: a compiled language that could not
        // be built where the checks run), else by the status's own word (ENUM_WORDS).
        if (gone) parts.push(T("design attempts with nothing to review: {n} ({how})",
          {n: gone, how: lost.map(([status, count]) => (Object.hasOwn(REASONS, status) ? T(REASONS[status]) : enumWord(status))
            + ": " + count).join(", ")}));
        return {parts, status: gone || !record.accepted ? "gap" : "done"};
      };
      // A controller job may design again before its seal (freeze.design_calls): every call, with why one did
      // not run. A call its leaf test policy turned off (design_off) says nothing new: alone it adds no item, as before.
      const calls = (freeze.design_calls || []).map((call, position) => ({...call, n: position + 1}))
        .filter(call => !(call.outcome === "not_run" && call.reason === "design_off"));
      // Why the capture after a design took designed files out again (a call's dropped.reason, then what its
      // dropped.also lists: the capture's own words for the cause), in the page's words. A record that names
      // no cause, of a job before the capture said one, gets none: nothing here guesses it. The third cause is
      // a designed file's own check that failed or ran out of its time there, and also one that passed and did
      // not repeat, which is no "did not pass": the words say both.
      const dropWord = code => code === "original_changed_in_baseline" ? T("the original changed during the capture")
        : code === "breaks_retained_check" ? T("they broke a check of the project")
        : code === "designed_tests_fail_baseline" ? T("their own checks did not pass in the capture, or not the same way in every run") : "";
      const dropWhy = dropped => [dropped.reason, ...(dropped.also || [])].map(dropWord).filter(Boolean).join(T("; "));
      // Whether designed tests stay after it: then the baseline it captured holds them, and the design is no gap.
      const dropStays = dropped => dropped.kept > 0;
      const tookOut = dropped => {
        const n = (dropped.tests || 0) + (dropped.performance || 0), why = dropWhy(dropped);
        const what = n === 1 ? T("1 designed file taken out again") : T("{n} designed files taken out again", {n});
        // (The marks between the parts are the language's: a translation has its own brackets and its own semicolon.)
        return (why ? T("{what} ({why})", {what, why}) : what) + " · " + T("designed tests that stay: {n}", {n: dropped.kept});
      };
      const several = calls.length > 1 || Boolean(design) && calls.some(call => call.outcome !== "done");
      const records = design ? design.calls || [design] : [];
      const notRun = call => T("not run: {reason}", {reason: reasonName(call.reason) || enumWord(call.outcome)});
      const callLine = call => {
        const record = call.record != null ? records[call.record] : null, designed = (record && record.designed_for) || [];
        const named = designed.length ? T("designed for {ids}", {ids: designed.join(", ") + (record.designed_for_total > designed.length ? ", …" : "")})
          : call.leaves ? T("leaves {ids}", {ids: call.leaves.join(", ") || "—"}) : T("every open leaf");
        const result = record ? designParts(record).parts.join(" · ") : call.outcome === "not_run" ? notRun(call)
          : enumWord(call.status === "ok" ? call.outcome : call.status || call.outcome);
        // A call that committed tests leaves the baseline to the capture that follows it: which one that was and
        // what it left open, that it is still owed, or that it took designed files out again: all of them (the
        // baseline is then the one from before), or some, with the others in the baseline it captured.
        const stays = call.dropped && dropStays(call.dropped), why = call.dropped ? dropWhy(call.dropped) : "";
        const open = call.dropped && !stays ? "" : call.missing_leaves == null ? "" : call.missing_leaves === 0 ? T("every leaf has a valid test")
          : call.missing_leaves === 1 ? T("1 leaf still without a valid test") : T("{n} leaves still without a valid test", {n: call.missing_leaves});
        const captured = call.dropped && !stays ? (why ? T("its files were dropped: {why}", {why}) : T("its files were dropped after the capture"))
          : call.baseline ? T("captured {id}", {id: call.baseline}) + (stays ? " · " + tookOut(call.dropped) : "")
          : call.recapture_owed ? T("its baseline is still to be captured") : "";
        return {label: [T("Call {n}", {n: call.n}), call.round != null ? T("round {n}", {n: call.round}) : "", named, result, captured, open]
          .filter(Boolean).join(" · "),
          status: record ? designParts(record).status : call.outcome === "not_run" ? "skipped" : call.status === "error" ? "failed"
            : call.status === "blocked" ? "gap" : "done"};
      };
      const rule = T("Designers write tests for the selected leaves without a valid one; a test is accepted when it passes the validity trial on the original and its review");
      const again = several ? " " + T("Before the seal a controller job may design again, for the leaves still open; each call that ran designers keeps its own record.") : "";
      if (design) {
        const shown = designParts(design);
        // No record yet: the design is running while the stage is. Once the job built its authoring
        // workspace without one, the design stopped before it could write it.
        const ended = !design.recorded && state !== "active" && !failedHere && Boolean(auth);
        out.items.push(item("step", T("Test design"),
          design.recorded ? shown.status : ended ? "gap" : later(false, true),
          {value: design.recorded ? shown.parts.join(" · ") : ended ? T("ended without a record") : "", rule: rule + again,
           ...(several ? {criteria: calls.map(callLine)} : {})}));
      } else if (calls.length) {
        // Every call that reached the tool ran no designer: what the newest one says, and each of them when there are several.
        const newest = calls[calls.length - 1];
        out.items.push(item("step", T("Test design"), newest.outcome === "not_run" ? "skipped" : "gap",
          {value: newest.outcome === "not_run" ? notRun(newest) : enumWord(newest.status || newest.outcome), rule: rule + again,
           ...(several ? {criteria: calls.map(callLine)} : {})}));
      }
      // After a design committed tests the baseline is captured again, a step of its own: owed, captured (also
      // where it took some designed files out again and holds the others), or ended with every designed file
      // dropped, which alone is a gap. Shown for the newest design that committed any.
      const committing = (freeze.design_calls || []).filter(call => call.baseline || call.recapture_owed || call.dropped);
      if (committing.length) {
        const newest = committing[committing.length - 1];
        const stays = newest.dropped && dropStays(newest.dropped), why = newest.dropped ? dropWhy(newest.dropped) : "";
        out.items.push(item("step", T("Baseline with the designed tests"),
          newest.dropped && !stays ? "gap" : newest.baseline ? "done" : later(false, phase === "baseline"),
          {value: newest.dropped && !stays ? (why ? T("designed tests dropped: {why}", {why}) : T("designed tests dropped after the capture"))
            : newest.baseline ? T("captured {id}", {id: newest.baseline}) + (stays ? " · " + tookOut(newest.dropped) : "") : T("to be captured"),
           rule: T("After a design committed tests, the original's baseline is captured again as a step of its own before the seal")}));
      }
      const leaves = freeze.leaf_tests;
      if (leaves) out.items.push(item("gate", T("Every leaf covered by a valid test"),
        leaves.status === "blocked" ? (failedHere ? later(false, false) : "failed") : leaves.missing || leaves.exempted ? "gap" : "done",
        {value: T("{valid}/{leaves} leaves with a valid test", {valid: leaves.valid, leaves: leaves.valid + leaves.missing + leaves.exempted})
          + (leaves.missing ? " · " + T("{n} without one", {n: leaves.missing})
             + ((leaves.missing_ids || []).length ? " (" + leaves.missing_ids.join(", ") + ")" : "") : "")
          + (leaves.exempted ? " · " + T("{n} exempted", {n: leaves.exempted}) : ""),
         rule: T("Valid: public interfaces only, passes and repeats on the original, runs its cases, and, where the leaf owns Python functions to knock out, fails by behavior when they are knocked out")}));
      // The workspace is made without a file of the original; its tests and history never enter it. Its source
      // is lent to each author call and taken back: how many calls were lent files so far, and how many files.
      const leaked = auth && (auth.original_tests_copied_to_authoring || auth.original_history_copied_to_authoring);
      const lent = auth && auth.source_reference ? auth.source_reference : null;
      out.items.push(item("step", T("Authoring workspace"), auth ? (leaked ? "failed" : "done") : later(false, false),
        {value: auth ? T("contract + knowledge · {files}", {files: plural(auth.protected_files, "verifier-owned file")})
          + (lent && lent.author_calls ? " · " + T("original source lent in {calls} ({files})",
            {calls: plural(lent.author_calls, "author call"), files: plural(lent.files ?? 0, "file")}) : "") : "",
         rule: T("New repository with the contract and knowledge; no original tests or history. Each author call is lent, read-only, the original's source of the capabilities it works on, and the files are taken back when the call ends")}));
      out.items.push(item("step", T("Verification bundle"), freeze.bundle ? (freeze.bundle === "exported" ? "done" : "gap") : later(false, false),
        {value: freeze.bundle === "unavailable" ? T("unavailable — not a pass") : enumWord(freeze.bundle), rule: T("Portable copy of the frozen comparisons for CI")}));
      out.items.push(item("gate", T("Frozen seals"), freeze.checkpoint ? "done" : later(false, false),
        {value: freeze.checkpoint ? T("checkpoint {phase}", {phase: enumWord(freeze.checkpoint.phase)}) : "",
         rule: T("sha256 of every frozen file; any later change stops the job")}));
      return out;
    }
    if (stage.id === "rewrite") {
      const counters = progress.counters || {};
      const maxAttempts = limits.max_attempts, maxOpt = limits.max_optimization_attempts ?? null;
      const running = state === "active" && ["refactoring", "restoring"].includes(phase);
      // A round's directory exists before its runner returns; only rounds with a runner result are finished.
      const finished = attempts.filter(a => a.runner_invoked === false || (a.exit_code !== null && a.exit_code !== undefined));
      const done = finished.length ? finished[finished.length - 1] : null;
      const unfinished = last && !finished.includes(last) ? last : null;
      // An author that returned leaves its record at once; its files are integrated and committed after
      // that, still in this phase. Until then the page is on that call, not on a next one that has not begun.
      const settling = running && !unfinished && Boolean(done) && done.runner_invoked !== false
        && (done.generated === null || done.generated === undefined);
      const current = running ? (unfinished ? unfinished.n : settling ? done.n : attempts.length + 1) : null;
      const mode = m.calls.length ? modeName(m.calls[m.calls.length - 1]) : "";
      const call = {n: current, mode: mode || T("working")};
      out.now = settling ? T("Author call {n} returned; its files are being integrated.", call)
        : running ? T("Author call {n}: {mode} in the authoring workspace.", call)
        // The calls the flow draws are counted where the page has them: an author call that only reviews makes no
        // attempt of its own, and a real run's page said "6 author calls" under a flow of seven.
        : done ? T("{calls} completed.", {calls: plural(Math.max(finished.filter(a => a.runner_invoked !== false).length,
          ((view.flow || {}).steps || []).filter(step => step.kind === "tool" && step.tool === "run_agent" && step.job !== "draft"
            && !["running", "pending", "not_triggered", "skipped", "invalid"].includes(step.status)).length), "author call")})
          + (counters.workspace_calls ? " " + T("{n} in implementation workspaces", {n: counters.workspace_calls}) : "")
        : latest || T("Waiting for the contract.");
      out.items.push(item("gate", T("Budgets"), job.phase === "budget_exhausted" ? "failed" : "done",
        {value: [maxAttempts ? T("≤ {n} author calls", {n: maxAttempts}) : T("failure-driven (no call cap)"), maxOpt !== null ? T("≤ {n} optimization rounds", {n: maxOpt}) : "",
          held ? T("≤ {n} performance repairs", {n: limits.performance.max_repairs ?? "?"}) : "",
          limits.runner_timeout ? T("runner ≤ {time}", {time: minutes(limits.runner_timeout)}) : "", limits.job_timeout ? T("job ≤ {time}", {time: minutes(limits.job_timeout)}) : "",
          limits.max_total_tokens != null ? T("≤ {tokens} tokens", {tokens: tokens(limits.max_total_tokens)}) : ""].filter(Boolean).join(" · "),
         rule: T("Repair stops after 3 rounds without fewer failing tests and the best candidate is delivered; optimization has its own allowance; deadlines always apply")}));
      if (view.draft) {
        // The draft job of a pair writes the first implementation while this job freezes; this job imports it.
        const status = view.draft.status;
        // Only a job that is queued or running is shown as writing: a status the page does not know is no progress.
        const drafted = status === "draft_ready" ? "done" : status === "failed" ? "failed"
          : status === "cancelled" || status === "cancelling" ? "stopped" : status === "paused" ? "paused"
          : status === "queued" || status === "running" ? "active" : "unknown";
        // In parallel mode a draft job goes on after its first implementation: it compares what it wrote and repairs it
        // until this job seals (strategies.advice.planned). One that has compared is such a job (run-flow.js: draftCompared).
        const repairs = (view.draft.steps || []).some(step => step.tool === "compare_behavior" && !["queued", "pending", "skipped"].includes(step.state));
        out.items.push(item("step", T("Draft job"), drafted,
          {value: "job " + String(view.draft.job_id || "").slice(0, 8) + " · " + (drafted === "done" ? T("first implementation ready")
            : drafted === "active" ? (repairs ? T("comparing and repairing the first implementation") : T("writing the first implementation")) : T(LABEL[drafted])),
           rule: T("A second job writes the first implementation on its own clone while this job freezes the contract; this job imports it after its seal and verifies it itself")
             + (repairs ? " " + T("In parallel mode the draft job compares and repairs what it wrote until this job seals; nothing it compared is evidence") : "")}));
        out.notes.push({href: "/api/jobs/" + view.draft.job_id, label: T("Open the draft job's record")});
      }
      const callStatus = running && !settling ? "active" : done ? (done.runner_invoked === false || done.exit_code === 0 ? "done" : "failed") : "pending";
      out.items.push(item("step", running ? T("Author call {n}", {n: current}) : done ? T("Author call {n}", {n: done.n}) : T("Author call"), callStatus,
        {value: running && !settling ? mode : done ? modeName(done.mode) + " · " + (done.adopted ? T("adopted from a workspace")
          : done.runner_invoked === false ? T("restored without an author")
          : T("exit {code}", {code: done.exit_code}) + (done.exit_code === 124 ? T(" (timeout)") : "") + " · " + minutes(done.duration)) : "",
         rule: T("A fresh runner reads the frozen contract, knowledge and bounded feedback, and the original's source of the capabilities it works on, lent read-only for the call")}));
      const integrated = !running && done && done.generated !== null && done.generated !== undefined;
      out.items.push(item("gate", T("Frozen inputs unchanged"), integrated ? "done" : running ? "pending" : failedHere ? "failed" : "pending",
        {rule: T("The runner may not change the contract, knowledge, feedback or branch")}));
      out.items.push(item("step", T("Integrate generated files"), integrated ? "done" : settling ? "active" : "pending",
        {value: integrated ? T("{files} · {kept} kept", {files: plural(done.generated, "file"), kept: plural(done.preserved, "verifier file")}) : "",
         rule: T("Original tests, oracles and licences stay verifier-owned; generated tests and symlinks are refused")}));
      out.items.push(item("step", T("Commit candidate"), !running && done && done.head ? "done" : "pending", {value: !running && done && done.head ? done.head : ""}));
      // With what the authors reported having used, when any call reported it (a controller's usage is in its own row).
      out.chips = [[T("Completed author calls"), String(counters.author_attempts ?? finished.length)
          + (counters.author_tokens != null ? " · " + T("{tokens} tokens", {tokens: tokens(counters.author_tokens)}) : "")],
        [T("Repairs"), String(counters.repair_attempts ?? 0)],
        [T("Optimizations"), String(counters.optimization_attempts ?? 0) + (maxOpt !== null ? "/" + maxOpt : "")]];
      // Counted apart from behavior repairs and from optimizations, against the owner's own limit.
      if (held) out.chips.push([T("Performance repairs"), String(counters.performance_repair_attempts ?? 0) + "/" + (limits.performance.max_repairs ?? "?")]);
      if (counters.accepted_attempt) out.chips.push([T("Saved candidate"), T("round {n} · {tokens} tokens", {n: counters.accepted_attempt, tokens: tokens(counters.accepted_tokens)})]);
      out.rounds = attempts;
      return out;
    }
    if (stage.id === "verify") {
      const a = last, v = a && a.verification, screen = a && a.screen, decision = a && a.decision, install = a && a.installation;
      const live = state === "active";
      const st = (done, status, running) => done ? status : live && running ? "active" : failedHere ? "failed" : "pending";
      out.now = live ? latest || T("Verifying the candidate.")
        : decision ? T("Round {n}: {decision} ({reason}).", {n: a.n, decision: decisionName(decision.next_action), reason: reasonName(decision.reason, held)}) : latest;
      out.items.push(item("gate", T("Owner candidate checks"), st(a && a.candidate_checks, a && a.candidate_checks && a.candidate_checks.passed ? "done" : "failed", phase === "candidate_checks"),
        {key: "owner-checks", value: limits.candidate_checks_configured ? (a && a.candidate_checks ? plural(a.candidate_checks.count, "check") : "") : T("none configured"),
         rule: T("Smoke checks on the committed candidate; may not change source, tests or HEAD")}));
      if (screen || (a && a.mode === "behavior_repair")) out.items.push(item("gate", T("Targeted screen"),
        screen ? suiteStatus(screen) : decision ? "skipped" : st(false, "pending", phase === "verifying"),
        {key: "screen", value: screen ? suiteText(screen) : decision ? T("the full suite ran directly") : "",
         rule: T("Failed checks, their dependency neighbours and global checks first; a pass is never acceptance")}));
      out.items.push(item("gate", T("Full retained suite"), st(v && v.scope === "full", suiteStatus(v), phase === "verifying"),
        {key: "full-suite", value: v && v.scope === "full" ? suiteText(v) : "", rule: T("Every retained check re-runs on this commit against the frozen original; unrun is a gap, never an inherited pass")}));
      out.items.push(item("gate", T("Fresh installation"), st(install, install && install.status === "passed" ? "done" : install && install.status === "not_configured" ? "gap" : "failed", phase === "installing"),
        {key: "installation", value: install ? (install.status === "not_configured" ? T("not configured") : T("{passed}/{total} steps · {status}", {passed: install.passed, total: install.total, status: enumWord(install.status)})) : "",
         rule: T("New venv with explicit build, install and smoke steps; failure blocks publication")}));
      out.items.push(item("gate", T("Behavior acceptance"), st(decision, decision && decision.behavior_accepted ? "done" : "failed", false),
        {key: "acceptance", value: decision ? (decision.behavior_accepted ? T("accepted") : T("{failed} · {n} unverified", {failed: plural(decision.failed_checks, "failed check"), n: decision.unverified_checks})) : "",
         rule: T("All retained checks pass and delivery checks pass; gaps are never counted as passes")}));
      // A candidate whose behavior is accepted is then measured against the original on the frozen benchmarks.
      // Not where the project declares no performance (limits.performance.not_declared, from the job's
      // configuration): no candidate of such a job is ever measured, so its gate says that and waits for nothing.
      // That sentence is the one place that says why the option its owner turned on did nothing: the item is
      // marked (``stays``) so that the detail does not fold it away with what is done or skipped.
      const measured = a && a.performance;
      if (timed && !held) out.items.push(item("gate", T("Performance against the original"),
        performanceStatus({status: "not_declared"}), {key: "performance", stays: true, value: performanceText({status: "not_declared"}),
         rule: T("The job measures the performance the project itself declares, and this project declares none: no benchmark is designed and no candidate is measured, which is neither a pass nor a gap")}));
      else if (held) out.items.push(item("gate", T("Performance against the original"),
        st(measured, measured && performanceStatus(measured), phase === "performance"),
        {key: "performance", value: performanceText(measured, true),
         rule: T("Original and candidate run the frozen benchmarks in turns in one batch on one machine; a benchmark fails when the candidate is more than {percent}% slower, or more where two runs of the original differed by more",
           {percent: limits.performance.tolerance_percent ?? "?"}),
         // The project's own benchmark commands, where the manifest declares some: each number with both sides' figures.
         ...(commandLines(measured).length ? {criteria: commandLines(measured)} : {})}));
      // A candidate that was restored has no comparison of its own: its size is the one measured on the code it
      // restored (the ledger says which candidate that was), else what the job's result says. Before, a run that
      // delivered a restored candidate showed its advisory size target as failed, with no number.
      const reusedFrom = (((((progress.ledger || {}).candidates || []).find(c => c.current) || {}).reused_evidence || {}).verification || {}).candidate;
      const earlier = !v && /^candidate-\d+$/.test(reusedFrom || "") ? (attempts[Number(reusedFrom.slice(10)) - 1] || {}).verification : null;
      const final = !v && !earlier && view.job && view.job.result && view.job.result.size && view.job.result.size.retained_percent != null ? view.job.result.size : null;
      const sized = v || (earlier && earlier.size ? earlier : null) || (final ? {budget_status: final.target_met ? "met" : "unmet",
        size: {total_tokens: (final.source_tokens ?? 0) + (final.configuration_tokens ?? 0), retained_percent: final.retained_percent, target_percent: final.target_percent}} : null);
      const size = sized ? sized.size : null, quality = progress.quality;
      out.items.push(item("step", T("Token target (advisory)"), sized && sized.budget_status ? (sized.budget_status === "met" ? "done" : "gap") : st(false, "gap", false),
        {value: size && size.total_tokens != null ? T("{tokens} tokens · {percent}% of original · target {target}%", {tokens: tokens(size.total_tokens),
            percent: size.retained_percent != null ? size.retained_percent.toFixed(1) : "?", target: size.target_percent})
            + (quality && quality.code_tokens != null ? T(" · code only {tokens} tokens ({percent}% of original) · {documented}% of public definitions documented",
                {tokens: tokens(quality.code_tokens), percent: quality.code_retained_percent != null ? quality.code_retained_percent.toFixed(1) : "?",
                 documented: quality.documented_percent != null ? quality.documented_percent.toFixed(0) : "?"}) : "") : "",
         rule: T("Reported separately; a miss never drops features or stops repairs")}));
      out.items.push(item("decision", T("Next action"), st(decision, decision && decision.unsafe ? "failed" : "done", false),
        {key: "next-action", value: decision ? `${decisionName(decision.next_action)} · ${reasonName(decision.reason, held)}` : "",
         rule: held ? T("Priority: restore › repair behavior › repair delivery › repair performance › simplify › finish")
           : T("Priority: restore › repair behavior › repair delivery › simplify › finish")}));
      const strategy = progress.strategy || {};
      if (strategy.name === "controller") {
        // What each round chose stands once: in the rounds table under this list when the job keeps a
        // ledger (ledgerFlow), else here.
        const tabled = Boolean(progress.ledger && (progress.ledger.rounds || []).length);
        const lines = tabled ? [] : (strategy.decisions || []).slice(-6).map(d => T("Round {n}: {outcome}", {n: d.round ?? "?",
          outcome: d.outcome === "applied" ? (d.tools || []).map(toolTitle).join(", ") : outcomeName(d.outcome)}));
        out.items.push(item("decision", T("Controller"), strategy.rounds ? "done" : "pending",
          {value: (lines.length ? lines.join(" · ") + " · " : (strategy.decisions || []).length ? "" : T("not consulted yet") + " · ")
             + T("{rounds}/{max} rounds · {calls} calls · {steps} mainline steps", {rounds: strategy.rounds ?? 0,
               max: strategy.max_rounds ?? "?", calls: strategy.calls ?? 0, steps: strategy.fixed_steps ?? 0})
             + (strategy.rounds && strategy.tokens != null ? " · " + usageText(strategy.tokens, strategy.cached_input_tokens) : ""),
           rule: T("The controller chooses each round's tool calls; when it cannot answer, the mainline takes the step")}));
      }
      if (decision && decision.failed_capabilities.length) out.chips = [[T("Failing capabilities"), decision.failed_capabilities.join(", ")]];
      out.rounds = attempts;
      return out;
    }
    if (stage.id === "deliver") {
      const result = m.result;
      // A controller's delivery is a tool that runs for a while (the report site, the delivery copy, a push).
      if (!m.terminal) { out.now = state === "active" ? T("Delivering the selected candidate.") : T("Runs when the job finishes."); return out; }
      out.now = result.summary || endedText(job);
      // A criterion that does not hold says why where the record does: observed to fail, or nothing configured to
      // check it (which is a gap of the delivery all the same, and no failure of the code).
      const left = (result.original_checks || {}).summary, speed = result.performance, aside = scopeAside(result);
      const unknowns = (Array.isArray(result.unknowns) ? result.unknowns : []).filter(question => question && typeof question === "object");
      const blocked = unknowns.filter(question => question.status === "blocked").length;
      // After the criteria, what the delivery recorded as a gap and no criterion that does not hold stands for
      // (otherGaps: the lines the end note says, which leads here). Before, a delivery whose one gap has no
      // criterion read "Completed with gaps" over criteria that all hold. A result without recorded gaps has none.
      const judged = outcomeCriteria(view, m);
      out.items.push(item("gate", T("Outcome: {label}", {label: overall(view, m).label}), m.status === "succeeded" ? "done"
        : ["completed_with_gaps", "delivered_with_failures"].includes(m.status) ? "gap" : "failed",
        {rule: T("Succeeded only when every criterion below holds; otherwise completed with gaps or failed"),
         criteria: [...judged.map(criterion => criterion.ok ? {label: criterion.label, status: "done"}
           : criterion.why === "unconfigured" ? {label: (criterion.subject || criterion.label) + " — " + T("not configured"), status: "skipped"}
           : {label: criterion.label, status: "gap"}), ...otherGaps(result, judged).map(label => ({label, status: "gap"}))]}));
      // Right after the outcome, what the delivery says of the code it kept, left out or could have kept, and of
      // what its size figures are made of (deliveryNotes): none of it but a broken join is a gap.
      out.items.push(...deliveryNotes(view));
      // Files that only left-out capabilities own and that the delivered code holds again: a repair widened the
      // scope the owner chose. Counts and capability ids; the paths are in the job's own record.
      const drift = result.scope_drift && typeof result.scope_drift === "object" ? result.scope_drift : null;
      // A result is the job's own record, passed on as it is: a count that is no number is no drift.
      if (drift && typeof drift.files === "number" && drift.files > 0) {
        const owners = Object.entries(drift.capabilities && typeof drift.capabilities === "object" ? drift.capabilities : {})
          .filter(([, files]) => typeof files === "number" && Number.isFinite(files));
        out.items.push(item("gate", T("Scope drift"), "gap", {
          value: T("files of left-out capabilities in the delivered code again: {n}", {n: drift.files}),
          rule: T("Files that only left-out capabilities own, found again at the same path in the delivered commit; their names are in the job's scope-drift.json"),
          criteria: [...owners.slice(0, 20).map(([capability, files]) => ({label: capability + ": " + plural(files, "file"), status: "gap"})),
            ...(owners.length > 20 ? [{label: T("+{n} more", {n: owners.length - 20}), status: "gap"}] : [])]}));
      }
      // The checks set aside because the original fails them too once what the selection removes is taken out.
      const scoped = scopeAsideItem(result);
      if (scoped) out.items.push(scoped);
      // Names, test ids and reasons come from the owner's private record; the public job record has counts.
      const record = progress.unresolved || {}, unresolved = record.failures || [];
      if (m.status === "delivered_with_failures" || unresolved.length) {
        // Every failing test with the verifier's short reason, so the user knows what is left to fix.
        const rows = unresolved.flatMap(failure => failure.tests.length ? failure.tests.map(test => [test.id, test.problem])
          : [[failure.check || T("Candidate defect"), failure.problem]]);  // a null check is a candidate defect
        const total = result.unresolved_total ?? record.total ?? rows.length, shown = rows.slice(0, 60);
        const criteria = shown.map(([label, problem]) => ({label: problem ? label + " — " + problem : label, status: "failed"}));
        if (total > shown.length) criteria.push({label: T("… and {n} more in the job's unresolved-failures.json", {n: total - shown.length}), status: "failed"});
        out.items.push(item("gate", T("Unresolved failures"), "failed", {
          // Worded like execution._unresolved_phrase: tests are counted only inside the checks that name them.
          value: [record.checks ? T("{tests} in {checks}", {tests: plural(record.tests, "test"), checks: plural(record.checks, "check")}) : "",
            record.checks_without_tests ? T("{checks} without test names", {checks: plural(record.checks_without_tests, "check")}) : "",
            record.candidate_defects ? plural(record.candidate_defects, "candidate defect") : ""].filter(Boolean).join(" · ")
            || plural(total, "failure"),
          rule: STOP_RULES[result.stop_reason] ? T(STOP_RULES[result.stop_reason], {n: result.stalled_rounds})
            : T("These retained checks still fail on the delivered candidate"),
          criteria}));
      }
      // What a delivery holds beside its checks: counts from the public result, never a name.
      if (left) out.items.push(item("gate", T("Original tests left out at conversion"), left.unverified ? "gap" : "done",
        {value: T("{tests} tests · {kept} criteria again · {migrated} migrated · {excluded} excluded · {unverified} unverified",
           {tests: left.tests ?? 0, kept: left.kept ?? 0, migrated: left.migrated ?? 0, excluded: left.excluded ?? 0, unverified: left.unverified ?? 0}),
         rule: T("A left-out test counts again when a recovered or a designed test stands for it; one nothing stands for stays unverified and the job ends with gaps")}));
      const replay = result.original_replay;
      if (replay) {
        const seen = (replay.summary || {}).public || {}, bound = (replay.summary || {}).coupled || {};
        // A replay that ran no test of any kind (no file started, or none gave a result) measured nothing.
        const ran = ["public", "coupled", "kept"].some(group => ((replay.summary || {})[group] || {}).tests > 0);
        out.items.push(item("step", T("Replay of the left-out tests"), replay.status !== "completed" || !ran ? "notrun" : seen.regressed ? "gap" : "done",
          // With every public test recovered into acceptance, none is left to replay: said, not shown as "0 of 0".
          {value: replay.status !== "completed" ? [enumWord(replay.status), enumWord(replay.reason)].filter(Boolean).join(" · ")
             : !ran ? T("No test was replayed")
             : !(seen.tests > 0) ? T("No public test left acceptance · {coupled} tests of private structure replayed, not judged", {coupled: bound.tests ?? 0})
             : T("{passed} of {tests} public tests that pass on the original pass on the delivered code · {coupled} tests of private structure not judged",
                 {passed: seen.candidate_passed ?? 0, tests: seen.original_passed ?? 0, coupled: bound.tests ?? 0}),
           rule: T("Run on the delivered code once the delivery is decided; a measure, it changes no status and reaches no agent")}));
      }
      if (speed && speed.status === "not_declared") {
        // Nothing was measured and nothing was to be held: the one sentence, no count, and neither done nor a gap.
        // It stands by itself (``stays``), outside the fold of what is done or skipped: nothing else says it.
        out.items.push(item("gate", T("Performance against the original"), performanceStatus(speed), {stays: true, value: performanceText(speed),
          rule: T("The job measures the performance the project itself declares, and this project declares none: no benchmark is designed and no candidate is measured, which is neither a pass nor a gap")}));
      } else if (speed && owedNothing(speed)) {
        // The project declares performance and none of it was owed a measurement: said as that, in the report's
        // words, with each claim and its reason under it. Neither done nor a gap, and never the rule of a delivery
        // that is slower. It stands by itself (``stays``), as the sentence of a project that declares none does.
        const repairs = speed.repairs || {}, claims = [...claimLines(speed), ...commandLines(speed)];
        out.items.push(item("gate", T("Performance against the original"), performanceStatus(speed), {stays: true,
          value: [T("none of the project's performance claims was to be measured against the delivered code"), T("no gap of the delivery"),
            repairs.used ? T("{used}/{max} performance repairs used", {used: repairs.used, max: repairs.max ?? "?"}) : "",
            speed.rolled_back_optimizations ? T("optimizations undone because they slowed the candidate: {n}", {n: speed.rolled_back_optimizations}) : ""]
            .filter(Boolean).join(" · "),
          rule: T("Each claim is one the plan said before the job was submitted would not be measured, because nothing of it is to be measured in this job or the job has no way to measure it: nothing was owed a measurement, which is neither a pass nor a gap, and the page claims nothing about performance"),
          ...(claims.length ? {criteria: claims} : {})}));
      } else if (speed) {
        const repairs = speed.repairs || {};
        // A job that measures what the project itself declares lists the project's claims, one line each, with the
        // claims in numbers before the counts of their benchmarks (claimCounts: what was measured on the delivered
        // code only where a comparison ran) and the models of the GPUs that ran any.
        const claims = [...claimLines(speed), ...commandLines(speed)], ran = ["passed", "failed", "inconclusive"].includes(speed.status);
        const models = (Array.isArray(speed.gpu_models) ? speed.gpu_models : []).filter(name => typeof name === "string" && name)
          .slice(0, 16).map(name => name.slice(0, 200));
        out.items.push(item("gate", T("Performance against the original"), performanceStatus(speed),
          {value: [...claimCounts(speed, ran),
             commandRows(speed).length ? T("{n} of the project's own benchmark commands", {n: commandRows(speed).length}) : "",
             performanceText(speed, true), ran && claims.length && models.length ? T("GPU measurements on {models}", {models: models.join(", ")}) : "",
             repairs.used ? T("{used}/{max} performance repairs used", {used: repairs.used, max: repairs.max ?? "?"}) : "",
             speed.rolled_back_optimizations ? T("optimizations undone because they slowed the candidate: {n}", {n: speed.rolled_back_optimizations}) : ""]
             .filter(Boolean).join(" · "),
           // The rule of the gap the result names: of what was not measured, or of a candidate that is slower.
           rule: speed.gap === "performance_not_measured"
             ? T("Something the project declares was to be measured against the delivered code and was not, or its measurement decided nothing: the candidate is delivered with that said, as a gap and never as a failure")
             : T("The delivered candidate was measured against the original on the frozen benchmarks; one that keeps the behavior and is slower than the owner allows is delivered with that said, as a gap and never as a failure"),
           ...(claims.length ? {criteria: claims} : {})}));
      }
      // What the job's own agents said and no check established. Only a blocked question changed the status.
      if (unknowns.length) out.items.push(item("gate", T("Questions nobody settled"), blocked ? "gap" : "skipped",
        {value: [blocked ? T("{n} blocked", {n: blocked}) : "", unknowns.length - blocked ? T("{n} open", {n: unknowns.length - blocked}) : ""]
           .filter(Boolean).join(" · "),
         rule: T("Recorded by the controller and settled by nobody: a blocked question keeps the delivery at completed with gaps until the controller records it as resolved or dropped; an open one is a note and changes no status"),
         criteria: unknowns.map(question => ({label: unknownText(question), status: question.status === "blocked" ? "gap" : "skipped"}))}));
      const reviews = (Array.isArray(result.reviews) ? result.reviews : []).filter(review => review && typeof review === "object");
      if (reviews.length) {
        const count = review => Number.isInteger(review.findings) ? review.findings : 0;
        const about = reviews.filter(review => review.delivered_code === true).reduce((sum, review) => sum + count(review), 0);
        // Marked for the owner's attention, as a flagged check is, while a report that may be about the delivered code holds a finding.
        const open = review => review.delivered_code !== false && count(review) > 0;
        out.items.push(item("step", T("Reviewers' reports"), reviews.some(open) ? "gap" : "done",
          {value: T("{findings} in {reports} · {delivered} of them about the delivered code",
             {findings: plural(reviews.reduce((sum, review) => sum + count(review), 0), "finding"), reports: plural(reviews.length, "report"),
              delivered: about}),
           rule: T("A reviewer's findings are its own words, which no check established: they change no status, and the reports are the owner's to read (nanolize job-state JOB --artifact ID). A finding that was neither repaired nor dismissed holds the delivery only as the blocked question the controller recorded for it"),
           criteria: reviews.map(review => ({status: open(review) ? "gap" : review.delivered_code === false ? "skipped" : "done",
             label: [review.artifact || "?", plural(count(review), "finding"),
               review.delivered_code === true ? T("about the delivered code ({id})", {id: review.candidate || "?"})
                 : review.delivered_code !== false ? T("which drafts it read cannot be told")
                 : review.candidate ? T("about the drafts of {id}, not the delivered code", {id: review.candidate})
                 : T("about drafts no candidate was saved from")].join(" — ")}))}));
      }
      const told = result.assertion_values;
      if (told) out.items.push(item("step", T("Assertion values given to repairs"), "done",
        {value: T("{cases} failing cases in {calls} author calls", {cases: told.cases ?? 0, calls: told.author_calls ?? 0})
           + (told.output_differences ? " · " + T("first differing output line of {n} checks", {n: told.output_differences}) : ""),
         rule: T("A repair is told what a failed assertion compared")}));
      // Evidence of the delivered code observed on another candidate with the same content (decision 26: the
      // delivery record's reused_evidence), by the candidate it was observed on.
      const reused = Object.entries(result.reused_evidence || {}).filter(([, found]) => found && found.candidate);
      if (reused.length) out.items.push(item("step", T("Evidence of the same code"), "done",
        {value: reused.map(([kind, found]) => T("{evidence} observed on {id}", {evidence: T(EVIDENCE_KINDS[kind] || kind), id: found.candidate})
          + (found.artifact ? " (" + found.artifact + ")" : "")).join(" · "),
         rule: T("Observed on another candidate with the same files, contract, revisions and check environment, and delivered on: nothing ran again for the delivered one")}));
      const site = result.report_site || {}, publication = site.publication || {};
      out.items.push(item("step", T("Report site"), site.status === "generated" ? "done" : site.status ? "gap" : "pending",
        {value: [enumWord(site.status), enumWord(site.publication_status).replaceAll("_", " ")].filter(Boolean).join(" · "),
         rule: T("Graph-first read-only report bound to this candidate and its evidence")}));
      out.items.push(item("gate", T("Source branch publication"), result.publication_status === "published" ? "done" : "skipped",
        {value: (job.branch || "") + " · " + enumWord(result.publication_status).replaceAll("_", " "),
         rule: T("Pushed only when succeeded and a publish remote is configured; never merged")}));
      // The delivered code is kept once as a standalone repository; uploading it waits for the user's click.
      if ((progress.report || {}).route === "/report/") out.notes.push({href: "/report/", label: T("Open the report")});
      const copy = progress.export || {};
      if (copy.status) {
        out.items.push(item("step", T("Local copy"), copy.status === "failed" ? "failed" : "done", {
          value: [copy.name, copy.status === "failed" ? "" : T("a folder next to the project's own"), copy.error].filter(Boolean).join(" · "),
          rule: T("The delivered code as a standalone repository in the working directory, saved once")}));
        if (copy.status === "uploaded" && safeURL(copy.url)) out.notes.push({href: safeURL(copy.url), label: T("Open on GitHub")});
        if (copy.status === "saved") out.actions.push({label: T("Upload to GitHub"), path: "/api/export/upload",
          confirm: T("Create a private GitHub repository named {name} and push this copy?", {name: copy.name})});
      }
      const url = safeURL(publication.url) || safeURL(result.url);
      if (url) out.notes.push({href: url, label: T("Open the published result")});
      return out;
    }
    return out;
  }

  // What the page calls a job tool (the catalog's title, in the page's language) and what a stage is
  // for; the tool's id while no catalog is known. start() sets both when the catalog arrives.
  let toolTitle = name => name || "?", stageDoes = () => "";
  function useCatalog(catalog, translate = text => text) {
    // A catalog that did not load, or is not one, names nothing.
    const tools = (catalog && typeof catalog.tools === "object" && catalog.tools) || {};
    const stages = new Map((catalog && Array.isArray(catalog.stages) ? catalog.stages : []).map(stage => [stage.id, stage]));
    toolTitle = name => Object.hasOwn(tools, name) && tools[name].title ? translate(tools[name].title) : name || "?";
    stageDoes = id => stages.has(id) && stages.get(id).does ? translate(stages.get(id).does) : "";
  }
  /* Whose step it is that no agent chose, as the stage's detail says it, by the job's strategy: the mainline's in
     a controller job, the fixed order's in a fixed job. The flow decides the same by the same field (run-flow.js:
     policyWord, and the line under its sentence), so that the page has one word for such a step.
     ``jobStrategy``: that field of a view, its flow's strategy. */
  const policyStep = strategy => strategy === "controller" ? T("the mainline's step") : T("the fixed order's step");
  const jobStrategy = view => ((view || {}).flow || {}).strategy;
  // Who asked for an operation, in words (job_tools: the caller of a call), in a job of ``strategy``.
  function callerName(caller, strategy) {
    return caller === "strategy:fixed" ? policyStep(strategy)
      : {"strategy:controller": T("chosen by the controller"), owner: T("called by the owner")}[caller] || caller || "";
  }
  // Why a controller round's answer was not used (strategies.controller); other outcomes as recorded.
  function outcomeName(outcome) {
    const text = {invalid: T("invalid answer"), unavailable: T("agent unavailable"), budget_exhausted: T("over budget"),
      usage_unknown: T("usage unknown"), disabled: T("mainline from here")};
    return text[outcome] || outcome;
  }
  // How a candidate was made (its record's `made`): an author call's mode, a restore, a merge or a workspace's drafts;
  // for one a parallel group made, the group: a request's version, or a split's merge of what its requests changed.
  function madeText(made) {
    const parts = list => (list || []).map(part => (part.id || "?") + " (" + plural(part.files ?? 0, "file") + ")").join(", ");
    const group = made.group, since = [...new Set((made.parts || []).map(part => part.since))];
    const over = since.length === 1 && since[0] ? " · " + T("changed since {id}", {id: since[0]}) : "";
    return made.by === "author" ? T("author · {mode}", {mode: modeName(made.mode) || "—"})
      : made.by === "restore" ? T("restore of {id}", {id: made.restored_from || "?"})
      : made.by === "merge" && group ? T("merge of parallel group {id}: {parts}", {id: group.id || "?", parts: parts(made.parts)}) + over
      : made.by === "merge" ? T("merge of {parts}", {parts: parts(made.parts)}) + over
      : made.by === "workspace" && group ? T("request {n} of parallel group {id} ({kind})", {n: group.request ?? "?", id: group.id || "?",
        kind: groupKind(group.kind)}) + (made.mode ? " · " + modeName(made.mode) : "")
      : made.by === "workspace" ? T("workspace {parts}", {parts: parts(made.workspaces)}) + (made.mode ? " · " + modeName(made.mode) : "")
      : made.by || "—";
  }
  // What a parallel group does with what its authors wrote: merges it into one candidate, or keeps each version.
  function groupKind(kind) {
    return kind === "split" ? T("split") : kind === "speculate" ? T("speculate") : kind || "?";
  }
  // The dependency layers of the scopes a parallel group or an author call writes (run_flow._layer), in words.
  function layerWords(layer) {
    const numbers = (layer && layer.numbers) || [];
    return numbers.length === 1 ? T("layer {n} of {of}", {n: numbers[0], of: layer.of ?? "?"})
      : T("layers {list} of {of}", {list: numbers.join(", "), of: layer.of ?? "?"});
  }
  // A time on a group's own time line, from its start: minutes and seconds.
  const clockTime = value => { const whole = Math.round(value); return Math.floor(whole / 60) + ":" + String(whole % 60).padStart(2, "0"); };

  /* The first implementation by layer (run_dashboard._layers): each layer's scopes, the calls that wrote
     them and the layer's state; a layer's scopes build on none of each other, so they are written at once.
     ``grouped`` (the ledger's first_in_groups): the job is in parallel mode and does not write layer by layer;
     its scopes are written at once, in one group or two. The rows are the same, the scopes in their layers
     with the calls that wrote them, and the heading and its rule say that the layers are no order of writing
     there. Every other job reads what it always read. */
  function layersItem(layers, grouped = false) {
    const status = layer => ({done: "done", active: "active", gap: "gap"})[layer.state] || "pending";
    const scopes = layers.reduce((total, layer) => total + (layer.scopes || []).length, 0);
    return item("step", grouped ? T("First implementation, its scopes in their layers") : T("First implementation by layer"),
      layers.every(layer => layer.state === "done") ? "done"
      : layers.some(layer => layer.state === "active") ? "active" : layers.some(layer => layer.state !== "pending") ? "gap" : "pending", {
      value: [plural(layers.length, "layer"), plural(scopes, "scope")].join(" · "),
      rule: grouped ? T("The layers say which scopes build on which. In parallel mode they are not written layer by layer: the authors write the scopes at the same time, in one group or two where the controller chooses no other order, each lent the original's source of what its scope builds on")
        : T("A scope comes after the scopes it builds on; the scopes of one layer build on none of each other, so their authors can write them at the same time"),
      criteria: layers.map(layer => ({status: status(layer), label: [T("Layer {n}: {scopes}", {n: layer.number, scopes: (layer.scopes || []).join(", ")}),
        (layer.calls || []).map(call => toolTitle(call.tool) + " " + (call.id || "?") + (call.outcome || call.status ? " (" + (call.tool === "run_parallel_agents"
          && call.outcome === "partial" ? T("partly done") : enumWord(call.outcome || call.status)) + ")" : "")).join(", ") || T("not written yet")].join(" · ")}))});
  }

  /* A parallel group as the rewrite stage shows it (run_dashboard._groups): a heading (its operation, what it
     does with what its authors wrote, the authors' mode, who chose it), a line of what it made, and one row per
     request with its scope, role, status, saved candidate, changed files, what the merge did to it (or how its
     version compared, and whether the job kept it) and when its session ran on the group's own time line, so
     that sessions at work at the same time are seen as such. ``strategy``: the job's (jobStrategy), for a group
     that no round chose. */
  function groupRows(group, strategy) {
    const by = group.round != null ? (group.follow ? T("round {n} · mainline", {n: group.round}) : T("round {n}", {n: group.round}))
      : group.by === "owner" ? T("called by the owner") : group.by === "policy" ? policyStep(strategy) : "";
    const merge = group.merge || null, versions = group.versions || null, requests = group.requests || [];
    const running = group.status === "running", kept = versions ? versions.find(version => version.kept) : null;
    const made = running ? T("{n} at a time", {n: group.width ?? "?"})
      : merge ? (merge.candidate_id ? T("merged into {id}", {id: merge.candidate_id}) : merge.blocked ? T("no candidate: {why}", {why: merge.blocked})
        : T("no candidate"))
      : versions ? [plural(versions.length, "version"), kept ? T("kept {id}", {id: kept.candidate_id})
        : versions.some(version => version.compared) ? T("none kept") : T("not compared yet")].join(" · ")
      : "";
    const outcome = {done: T("every request done"), partial: T("partly: a request failed, saved nothing or lost a path"),
      rejected: T("its candidate was refused"), no_candidate: T("no candidate made")}[group.outcome] || enumWord(group.outcome);
    const summary = [made, group.base ? T("from {id}", {id: group.base}) : "", group.layer ? layerWords(group.layer) : "",
      group.counted === false ? T("given back: no session counted") : "", running ? "" : outcome].filter(Boolean).join(" · ");
    const span = Math.max(1, ...requests.map(row => (row.start || 0) + (row.seconds || 0)));
    const rows = requests.map(row => {
      const conflicts = (merge && merge.conflicts) || [], number = row.request;
      const won = conflicts.filter(item => item.kept === number), lost = conflicts.filter(item => (item.dropped || []).includes(number));
      const removed = ((merge && merge.deleted) || []).filter(item => (item.requests || []).includes(number));
      const again = merge ? (merge.redone || []).find(item => item.request === number) : null;
      const version = versions ? versions.find(item => item.candidate_id && item.candidate_id === row.candidate_id) : null;
      const what = merge ? [won.length ? T("kept {paths}", {paths: won.map(item => item.path).join(", ")}) : "",
          lost.length ? T("lost {paths} to request {n}", {paths: lost.map(item => item.path).join(", "), n: [...new Set(lost.map(item => item.kept))].join(", ")}) : "",
          removed.length ? T("removed {paths}, which the merge kept", {paths: removed.map(item => item.path).join(", ")}) : "",
          again ? T("redone after a conflict by {id} ({outcome})", {id: again.by || "?", outcome: enumWord(again.outcome || again.status) || "—"})
            : (merge.rerun || []).includes(number) ? T("to be written again") : ""].filter(Boolean).join(" · ")
        : version ? [version.compared ? T("compared on {id}: {suite}", {id: version.compared.on || "?", suite: suiteText(version.compared)})
          : T("not compared yet"), version.kept ? T("kept") : ""].filter(Boolean).join(" · ") : "";
      const changes = row.changes ? [row.changes.added ? T("{n} added", {n: row.changes.added}) : "",
        row.changes.modified ? T("{n} changed", {n: row.changes.modified}) : "", row.changes.removed ? T("{n} removed", {n: row.changes.removed}) : ""]
        .filter(Boolean).join(", ") || T("no change") : "—";
      const status = row.state === "running" ? T("writing") : row.state === "waiting" ? T("not started yet")
        : row.state === "unknown" ? T("did not return")
        : [enumWord(row.status) || "?", row.status === "failed" && row.exit_code != null ? T("exit {code}", {code: row.exit_code}) : "",
          row.reason ? String(row.reason).replaceAll("_", " ") : "", row.time_limited ? T("stopped at the time limit") : "",
          row.unavailable ? T("the runner could not run") : ""].filter(Boolean).join(" · ");
      const tone = row.state === "running" ? "active" : row.state === "waiting" ? "pending" : row.status === "completed" ? "done"
        : ["failed", "rejected"].includes(row.status) ? "failed" : "gap";
      return {request: number, scope: row.scope || "—", role: row.role === "repair" ? T("repair") : row.role === "optimize" ? T("optimize") : T("implement"),
        status, tone, candidate: row.candidate_id || (row.not_saved ? T("not saved") : "—"), changes, what,
        session: row.start != null && row.seconds != null ? {text: clockTime(row.start) + "–" + clockTime(row.start + row.seconds),
          left: Math.min(98, Math.round(100 * row.start / span)), width: Math.max(2, Math.round(100 * row.seconds / span))} : null};
    });
    const conflicts = merge ? (merge.conflicts_total || 0) - (merge.conflicts || []).length : 0;
    const removed = merge ? (merge.deleted_total || 0) - (merge.deleted || []).length : 0;
    return {id: group.id || "?", title: [T("Parallel group {id}", {id: group.id || "?"}), groupKind(group.kind), modeName(group.mode) || "", by]
        .filter(Boolean).join(" · "), summary, rows, merged: Boolean(merge), speculating: Boolean(versions),
      status: running ? "active" : group.outcome === "done" ? "done"
        : ["rejected", "no_candidate"].includes(group.outcome) || ["error", "stopped", "interrupted"].includes(group.status) ? "failed" : "gap",
      notes: [conflicts > 0 ? T("{n} more conflicts", {n: conflicts}) : "", removed > 0 ? T("{n} more removed files", {n: removed}) : ""].filter(Boolean)};
  }
  /* Each candidate's row. Evidence of its code observed on another candidate with the same content
     names that candidate (run_dashboard._candidates: reused_evidence, decision 26): it is why no new
     run was needed. ``selectedBy`` "deliver": the delivery selected the selected candidate itself. */
  function candidateRows(candidates, selectedBy = null, checksConfigured = true) {
    return candidates.map(c => {
      const v = c.verification, reused = c.reused_evidence || {};
      const from = (kind, text) => reused[kind] && text !== "—" ? T("{evidence} · reused from {id}", {evidence: text, id: reused[kind].candidate || "?"}) : text;
      // A screen of the candidate's own after the comparison shown, which acceptance reads (a screen never counts).
      const screen = c.screen && c.screen.checks ? " · " + T("its own screen after it: {suite}", {suite: suiteText(c.screen)}) : "";
      return {id: [c.id || "?", c.current ? T("current") : "", c.selected ? (selectedBy === "deliver" ? T("selected by the delivery") : T("selected")) : ""]
          .filter(Boolean).join(" · "),
        made: madeText(c.made || {}),
        suite: from("verification", v ? (v.scope === "full" ? suiteText(v) : T("screen: {suite}", {suite: suiteText(v)})) : "—") + screen,
        suiteStatus: v ? suiteStatus(v) : "pending",
        // A job whose owner configured no delivery check has none to show, whatever a run of named checks left.
        delivery: !checksConfigured ? T("not configured") : from("checks", c.delivery_checks ? enumWord(c.delivery_checks) : "—"),
        install: from("installation", c.installation ? (c.installation === "not_configured" ? T("not configured") : enumWord(c.installation)) : "—"),
        behavior: c.accepted === true ? T("accepted") : c.accepted === false ? (v.checks.failed ? plural(v.checks.failed, "failed check")
          : T("not accepted")) : "—",
        behaviorStatus: c.accepted === true ? "done" : c.accepted === false ? "failed" : "pending",
        reused: Object.keys(reused).length > 0 || Boolean(screen),
        ...(c.performance ? {performance: performanceText(c.performance), performanceStatus: performanceStatus(c.performance)} : {})};
    });
  }
  // The advice's next step: an author mode, a restore, or one of these actions.
  function adviceName(action) {
    const text = {deliver: T("Deliver"), verify: T("Verify"), fail: T("Stop"), pause: T("Pause")};
    return text[action] || modeName(action) || "—";
  }
  // A controller's usage: its tokens (what a token budget counts) and, apart, how much of their input was cached.
  function usageText(total, cached) {
    return total == null ? null : cached == null ? T("{tokens} tokens", {tokens: tokens(total)})
      : T("{tokens} tokens · {cached} cached input", {tokens: tokens(total), cached: tokens(cached)});
  }
  // The condition a call ran on (run_flow.condition), in words.
  function conditionText(when) {
    return when ? T("if call {n} ended {outcomes}", {n: when.call ?? "?", outcomes: (when.outcome || []).map(word => String(word).replaceAll("_", " ")).join(" / ") || "?"}) : "";
  }
  // Why a round's delegation to the mainline stopped (run_flow.delegations: stopped), in words; "" while it goes on.
  function stopText(stopped, until, stageTitle) {
    if (!stopped) return "";
    const said = value => String(value ?? "?").replaceAll("_", " ");
    switch (stopped.reason) {
      // The owner's decision 62: a batch that did not run to its end takes no step of its follow.
      case "cut": return T("its batch did not run to its end ({tool}: {word})", {tool: toolTitle(stopped.tool), word: enumWord(stopped.word) || said(stopped.word)});
      case "owner": return T("the owner acted");
      case "resumed": return T("the job was resumed, and a resumed job asks the controller again");
      case "steps": return T("it took {n} steps, as many as it may", {n: stopped.steps ?? "?"});
      case "outcome": return T("{tool} ended {word}, which the mainline does not go on from", {tool: toolTitle(stopped.tool), word: enumWord(stopped.word) || said(stopped.word)});
      case "stop": return T("the mainline stops here");
      case "stage": return T("the mainline's next step, {tool}, is past {stage}", {tool: toolTitle(stopped.tool), stage: stageTitle(until)});
      case "decision": return T("the advice decides {action}, which is the controller's to choose", {action: adviceName(stopped.action)});
      case "asked": return T("the controller was asked again");
      case "not_asked": return T("the controller was not asked again ({outcome})",
        {outcome: said(Object.hasOwn(ENUM_WORDS, stopped.outcome) ? T(stopped.outcome) : stopped.outcome)});
      case "ended": return T("the job ended ({status})", {status: JOB_STATUS[stopped.status] ? T(JOB_STATUS[stopped.status]) : said(stopped.status)});
      case "paused": return T("the job waits for its owner");
      default: return said(stopped.reason);
    }
  }
  /* Each round's answer, calls (a call's condition, and its receipt when it did not end ok) and usage, with the
     advice it saw when it has one. A round that delegated to the mainline says how far, which steps the mainline
     took and why it stopped. ``stageTitle``: a stage id in the page's words. */
  function controllerRows(rounds, stageTitle = id => String(id ?? "?")) {
    const called = call => {
      const notes = [conditionText(call.when), call.status === "ok" ? "" : String(enumWord(call.status)).replaceAll("_", " ")].filter(Boolean);
      return toolTitle(call.tool) + (notes.length ? " (" + notes.join(": ") + ")" : "");
    };
    return rounds.map(r => {
      const own = r.calls.map(called).join(", "), follow = r.follow;
      let delegated = "";
      if (follow) {
        const steps = (follow.steps || []).map(called).join(" → ") || T("no step"), why = stopText(follow.stopped, follow.until, stageTitle);
        const stage = stageTitle(follow.until);
        delegated = (own ? T("then the mainline up to {stage}: {steps}", {stage, steps}) : T("the mainline up to {stage}: {steps}", {stage, steps}))
          + " · " + (why ? T("stopped: {why}", {why}) : T("still delegating"));
      }
      const a = r.acceptance;
      return {n: r.round ?? "?", answer: r.outcome === "applied" ? T("answered") : outcomeName(r.outcome) || "—",
        calls: [own, delegated].filter(Boolean).join(" · ") || "—",
        // Where the job stood against delivery when the round was asked (its context's acceptance).
        stood: !a ? null : [a.status === "blocked" ? T("nothing deliverable") : JOB_STATUS[a.status] ? T(JOB_STATUS[a.status]) : a.status || "?",
          a.best_reachable ? T("best reachable") : "", a.failed ? plural(a.failed, "failure") : "",
          a.closable ? T("{n} closable", {n: a.closable}) : ""].filter(Boolean).join(" · "),
        usage: usageText(r.tokens, r.cached_input_tokens),
        advice: !Object.hasOwn(r, "advice") ? null : adviceName(r.advice)
          + (r.followed === true ? " · " + T("followed") : r.followed === false ? " · " + T("not followed") : "")};
    });
  }

  /* Links open only as http(s); everything else on the page is text. */
  function safeURL(value) {
    try { const url = new URL(value); return ["https:", "http:"].includes(url.protocol) ? url.href : null; } catch { return null; }
  }
  function shortTime(value) {
    const parsed = Date.parse(value);
    return Number.isFinite(parsed) ? new Date(parsed).toLocaleTimeString("en-GB", {hour12: false}) : value || "";
  }
  /* Agent progress and job events in one newest-first list. */
  function timeline(view) {
    const rows = [], events = view.job ? view.job.events : [];
    for (const [position, event] of events.entries())
      rows.push({at: Date.parse(event.time) || 0, time: shortTime(event.time), stage: view.model.event_stages[position],
        message: event.message || "", phase: event.phase || ""});
    for (const event of view.events) {
      const stage = event.stage === "scope" ? 1 : 0;  // the host agent records stages 01-02 only
      rows.push({at: Date.parse(event.time) || 0, time: shortTime(event.time), stage,
        message: event.message || T("{title}: {status}", {title: T(view.model.stages[stage].title), status: enumWord(event.status)}),
        phase: "agent · " + event.status});
    }
    return rows.map((row, order) => ({...row, order})).sort((a, b) => b.at - a.at || b.order - a.order);
  }
  function roundRows(attempts) {
    return attempts.map(a => {
      const v = a.verification;
      return {n: a.n, mode: modeName(a.mode) || "—",
        author: a.adopted ? T("adopted") : a.runner_invoked === false ? T("restored") : a.exit_code === null || a.exit_code === undefined ? T("running")
          : T("exit {code}", {code: a.exit_code}) + " · " + minutes(a.duration),
        suite: v ? (v.scope === "full" ? suiteText(v) : T("screen: {suite}", {suite: suiteText(v)})) : "—",
        suiteStatus: v ? suiteStatus(v) : "pending",
        install: a.installation ? (a.installation.status === "not_configured" ? T("not configured") : enumWord(a.installation.status)) : "—",
        decision: a.decision ? decisionName(a.decision.next_action) : "—",
        ...(a.performance ? {performance: performanceText(a.performance), performanceStatus: performanceStatus(a.performance)} : {})};
    });
  }

  /* ------------------------------ browser ------------------------------ */
  const SVG = "http://www.w3.org/2000/svg";
  const ICON_PATHS = {
    done: [["path", {d: "M3.5 8.5l3 3 6-7", fill: "none", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round"}]],
    failed: [["path", {d: "M4.5 4.5l7 7m0-7l-7 7", fill: "none", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round"}]],
    gap: [["path", {d: "M8 3.8v5.4", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round"}], ["circle", {cx: "8", cy: "12.2", r: "1.2", fill: "currentColor"}]],
    pending: [["circle", {cx: "8", cy: "8", r: "5", fill: "none", stroke: "currentColor", "stroke-width": "1.6"}]],
    unknown: [["circle", {cx: "8", cy: "8", r: "5", fill: "none", stroke: "currentColor", "stroke-width": "1.6", "stroke-dasharray": "1 2.4"}]],
    notrun: [["circle", {cx: "8", cy: "8", r: "5", fill: "none", stroke: "currentColor", "stroke-width": "1.6", "stroke-dasharray": "2.4 2.2"}]],
    skipped: [["path", {d: "M4 8h8", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round"}]],
    looped: [["path", {d: "M12.6 6.2A5 5 0 1 0 13 9.5", fill: "none", stroke: "currentColor", "stroke-width": "1.8", "stroke-linecap": "round"}],
      ["path", {d: "M13.2 2.8v3.6H9.6", fill: "none", stroke: "currentColor", "stroke-width": "1.8", "stroke-linecap": "round", "stroke-linejoin": "round"}]],
  };
  ICON_PATHS.stopped = ICON_PATHS.failed;
  ICON_PATHS.paused = [["path", {d: "M5.5 4v8m5-8v8", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round"}]];

  /* What the tab of a run's page says of the run, for whoever left it open (the run page and the overview page
     both): `kind` picks the icon's dot, `label` is the state in words, `title` the tab's title. A run that waits
     for its owner says so before anything else; one at work says the project alone. `state`: overall(view, model). */
  function tabState(view, state) {
    const v = view && typeof view === "object" ? view : {}, s = state || {label: T("Preparing"), cls: ""};
    const needs = ((v.flow || {}).focus || {}).state === "attention";
    const named = typeof v.project === "string" && v.project ? T("{project} · nanolize run", {project: v.project}) : T("nanolize run");
    return {kind: needs ? "attention" : s.cls || "idle", label: needs ? T("Needs you") : s.label,
      title: (needs ? T("Needs you") + " · " : s.cls && s.cls !== "active" && s.label ? s.label + " · " : "") + named};
  }
  /* The tab's icon as a data URL: the mark's letter with its stars, on a tile of the page's ground, and at its
     corner a dot in the color of the run's state. The colors are the theme's solid fills (theme.css) and the
     mark's two greens, written out: an icon reads no stylesheet. */
  const TAB_MARKS = {active: "#248FFF", attention: "#FDD506", paused: "#FDD506", gap: "#FDD506", done: "#76B900", failed: "#E6364E", idle: "#6B6E72"};
  const MARK_PATH = "M6.2 20V5.8M6.2 11.8C6.2 8.17 8.66 6.3 12.35 6.3C15.73 6.3 17.8 8.46 17.8 12.3V20";
  const MARK_STAR = "M15.62 4.83Q15.96 6.9 18.02 7.23Q15.96 7.57 15.62 9.63Q15.29 7.57 13.22 7.23Q15.29 6.9 15.62 4.83z";
  function tabIcon(kind) {
    const star = (x, y) => '<circle cx="' + x + '" cy="' + y + '" r="1.15" fill="#C4F06E"/>';
    return "data:image/svg+xml," + encodeURIComponent(
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="1.5 1.5 21 21"><rect x="1.5" y="1.5" width="21" height="21" rx="4.4" fill="#050607"/>'
      + '<path d="' + MARK_PATH + '" fill="none" stroke="#76B900" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>'
      + star(6.2, 5.8) + star(6.2, 20) + '<path d="' + MARK_STAR + '" fill="#C4F06E"/>'
      + '<circle cx="17.6" cy="17.6" r="5" fill="' + (Object.hasOwn(TAB_MARKS, kind) ? TAB_MARKS[kind] : TAB_MARKS.idle) + '" stroke="#050607" stroke-width="1.6"/></svg>');
  }

  // Static page text, translated in place: only text nodes change, so markup inside stays.
  const PAGE_TEXT = ["nanolize run", "Detailed progress", "Overview", "Back to the overview of this run", "Where the run is now", "Run flow", "Flow",
    "Each row is one lap: the run starts a new one whenever it goes back to an earlier stage.",
    "Stages", "Understanding / verifier", "Implementer", "Steps", "Done", "Failed or regressed",
    "Not run, with gaps, blocked or waiting", "Running", "Done, no verdict", "Skipped",
    "Rn: the calls the controller chose in round n", "Planned, not run yet", "Not triggered: its condition was not met",
    "Rn · mainline: the mainline's steps that round n delegated", "Legend",
    "One under the other: at the same time (a parallel group's authors, a pair's draft job)",
    "Selection page · this run's owner-configured review. Choose capabilities, then press",
    ".", "Capability selection",
    "The flow shows what was done, in the order it was done: the host agent's steps as it reported them, the job's from its own records. Passing checks are bounded evidence, not proof of full equivalence."];
  function translatePage(doc) {
    for (const node of doc.querySelectorAll("[data-i18n]")) for (const child of node.childNodes) {
      const value = child.nodeType === 3 ? child.nodeValue.trim() : "";
      if (value && PAGE_TEXT.includes(value)) child.nodeValue = child.nodeValue.replace(value, T(value));
    }
    for (const node of doc.querySelectorAll("[data-i18n-attr]")) {
      const name = node.getAttribute("data-i18n-attr"), value = node.getAttribute(name);
      if (PAGE_TEXT.includes(value)) node.setAttribute(name, T(value));
    }
  }

  function start(win) {
    const doc = win.document;
    // Another page may load this script for what it exports (the trajectory page draws the function graph with
    // run-graph.js, which shares this script's words): only a page that has the run page's flow is the run page.
    if (!doc.getElementById("flow")) return null;
    setLocale(doc.documentElement.lang);  // the server picks the page language per run
    translatePage(doc);
    const $ = id => doc.getElementById(id);
    function h(tag, cls, ...children) {
      const node = doc.createElement(tag);
      if (cls) node.className = cls;
      for (const child of children) if (child !== null && child !== undefined && child !== false)
        node.append(typeof child === "string" ? doc.createTextNode(child) : child);
      return node;
    }
    function icon(state) {
      const wrap = h("span", "ico c-" + state);
      if (state === "active") { wrap.append(h("span", "spin")); return wrap; }
      const svg = doc.createElementNS(SVG, "svg");
      svg.setAttribute("viewBox", "0 0 16 16");
      for (const [tag, attrs] of ICON_PATHS[state] || ICON_PATHS.pending) {
        const node = doc.createElementNS(SVG, tag);
        for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
        svg.append(node);
      }
      wrap.append(svg);
      return wrap;
    }
    function link(target, cls) {
      const a = h("a", cls, target.label);
      a.href = target.href; a.target = "_blank"; a.rel = "noopener noreferrer";
      return a;
    }
    const pad = n => String(n).padStart(2, "0");
    // The time a span is measured to: the page's own clock where one is set (a page that replays recorded moments
    // sets it to the moment shown, as the flow reads it: run-flow.js nowMs), else now.
    const clock = () => typeof win.NANOLIZE_CLOCK === "function" ? win.NANOLIZE_CLOCK() : Date.now();
    let lastView = null, lastKey = "", lastOk = 0, failures = 0, timer = null, selected = null, generation = 0, stopped = false;
    let catalog = null, shownStage = null;
    const pending = new Set();  // action paths with a request in flight; renders replace their buttons
    const linked = /^#stage-([1-9][0-9]?)$/.exec(win.location.hash || "");
    if (linked) selected = Number(linked[1]) - 1;  // a shared link opens that stage once it has been reached
    // The link this page was opened with carries the page's key. The cookie it brought is what counts
    // from here on, so the key leaves the address bar (a reload is served for the cookie).
    if (/[?&]key=/.test(win.location.search || "")) {
      try { win.history.replaceState(null, "", win.location.pathname + (win.location.hash || "")); } catch { /* ignore */ }
    }
    // Opening a stage from the flow: the stage the run is in is "no selection", so the page follows the run again.
    const openStage = id => {
      if (!lastView) return;
      const m = model(lastView), index = m.stages.findIndex(stage => stage.id === id);
      if (index < 0 || !m.reached[index]) return;
      selected = index === m.current ? null : index;
      try { win.history.replaceState(null, "", selected === null ? win.location.pathname : "#stage-" + (index + 1)); } catch { /* ignore */ }
      render(lastView);
    };
    const flowUI = win.NanolizeRunFlow ? win.NanolizeRunFlow.mount(win, {onStage: openStage, onStep: step => step.stage && openStage(step.stage),
      selectedStage: () => shownStage, stageTitle: title => T(title), adviceName, enumWord, pauseText, pauseNeeds, resultFacts, droppedNote, endNote, endedText,
      stepLimit: view => stepLimit(view, clock()),
      // The run's own events, newest first, for the activity's tab of them: what the host agent and the job said, in
      // their words (once a box of its own under the activity, which listed much of the same a second time).
      events: view => timeline(view).map(row => ({time: row.time, stage: row.stage === null ? "" : pad(row.stage + 1), message: row.message, phase: row.phase})),
      // While the run waits for its owner, what the owner can do stands where the page says so: the job's resume
      // (its cancel stays with the stage's controls), and an answer to the question it waits for.
      nowActions: view => view.job && view.job.status === "paused"
        ? jobActions(view.job).filter(action => !action.confirm).map(actionButton) : [],
      onAnswer: sendAnswer,
      stepProgress: view => stepText((view.job || {}).step_progress)}) : null;

    function render(view) {
      const m = model(view);
      const showing = selected !== null && selected < m.stages.length && m.reached[selected] ? selected : m.current;
      $("title").textContent = view.project || T("nanolize run");
      const state = overall(view, m);
      // The tab says what the run needs of whoever left it open: a run takes hours, and a page in the background
      // was the same tab whether it ran, waited for its owner or had ended.
      const tab = tabState(view, state);
      doc.title = tab.title;
      signal(tab.kind, tab.label, view);
      const meta = $("jobmeta");
      meta.replaceChildren(h("span", "pill " + state.cls + (state.quiet ? " quiet" : ""), state.cls === "active" ? h("span", "spin") : null, state.label));
      if (!m.terminal) meta.append(h("span", "", T("Stage") + " ", h("b", "", pad(m.current + 1)), " · " + T(m.stages[m.current].title)));
      if (m.job) meta.append(h("span", "mono", "job " + m.job.job_id.slice(0, 8) + "…"));
      // The whole run's time: the sentence below says how long the step that runs has taken, and nothing said how long all of it had.
      const whole = runSpan(view, clock());
      if (whole) meta.append(h("span", "ran", whole.ended ? T("ran {time}", {time: span(whole.seconds)}) : T("running for {time}", {time: span(whole.seconds)})));
      const ago = h("span", "");
      ago.id = "ago";
      meta.append(h("span", "live" + (m.terminal ? " off" : ""), h("i"), ago));
      updateAgo(m.terminal);

      shownStage = m.stages[showing].id;
      if (flowUI) flowUI.render(view, catalog);
      renderDetail(view, m, showing);
      // The capabilities somebody works on right now are marked in the function graph.
      if (win.NanolizeRunFlow && win.NanolizeRunGraph && win.NanolizeRunGraph.live) win.NanolizeRunGraph.live(win.NanolizeRunFlow.liveLeaves(view));
    }

    /* The tab's icon (tabIcon); and for a viewer who asked for it one notice of the desktop when the run comes to
       need its owner or ends (never for the state the page opened in). */
    const NOTIFY_KEY = "nanolize.run.notify";
    let signalled = null;
    function signal(kind, label, view) {
      const icon = $("favicon");
      if (icon && typeof icon.setAttribute === "function") icon.setAttribute("href", tabIcon(kind));
      const before = signalled;
      signalled = kind;
      const wanted = (() => { try { return win.localStorage && win.localStorage.getItem(NOTIFY_KEY) === "on"; } catch { return false; } })();
      if (before === null || before === kind || !wanted || !["attention", "paused", "gap", "done", "failed"].includes(kind)) return;
      try {
        if (win.Notification && win.Notification.permission === "granted")
          new win.Notification(label + " · " + (view.project || "nanolize"), {tag: "nanolize-run-" + view.run_id});
      } catch { /* a browser that shows none */ }
    }
    /* The viewer's switch for that notice: a click asks the browser's leave once and keeps the choice in this browser. */
    function notifyToggle() {
      const node = $("notify");
      if (!node || !win.Notification || typeof node.addEventListener !== "function") return;
      const on = () => { try { return win.localStorage.getItem(NOTIFY_KEY) === "on" && win.Notification.permission === "granted"; } catch { return false; } };
      const show = () => { node.hidden = false; node.textContent = on() ? T("Notices on") : T("Notify me");
        node.setAttribute("aria-pressed", String(on())); node.title = T("A desktop notice when the run needs you or has ended"); };
      node.addEventListener("click", async () => {
        try {
          if (on()) win.localStorage.setItem(NOTIFY_KEY, "off");
          else if (await win.Notification.requestPermission() === "granted") win.localStorage.setItem(NOTIFY_KEY, "on");
        } catch { /* not kept */ }
        show();
      });
      show();
    }

    /* A table of the stage's detail, closed as the page opens: the items above it say where the stage is,
       the table what was made on the way. The page is drawn again with every answer, so what the viewer
       opened is kept here, by the table's name. */
    const unfolded = new Set();
    function fold(key, title, ...children) {
      const box = h("details", "fold", h("summary", "sub", title), ...children);
      box.open = unfolded.has(key);
      box.addEventListener("toggle", () => { if (box.open) unfolded.add(key); else unfolded.delete(key); });
      return box;
    }

    /* A list inside an item, which its reader opens (the commands of a pair's sessions, what a delivery
       lacks): closed as the page opens, and kept open across the page's redraws like a table (fold). */
    function openList(key, title, lines) {
      const box = h("details", "fold-in", h("summary", "", title), h("ul", "fold-lines", ...lines.map(text => h("li", "", text))));
      box.open = unfolded.has(key);
      box.addEventListener("toggle", () => { if (box.open) unfolded.add(key); else unfolded.delete(key); });
      return box;
    }

    function renderDetail(view, m, index) {
      const stage = m.stages[index], st = m.states[index], flow = stageFlow(view, m, index);
      const panel = $("detail");
      panel.className = "detail role-" + stage.role;
      panel.dataset.state = st;
      const head = h("div", "detail-h", h("span", "n", pad(index + 1)), h("h2", "", T(stage.title)),
        h("span", "role", h("i"), T(ROLES[stage.role])), h("span", "chip " + st, T(LABEL[st])));
      head.dataset.stage = stage.id;  // which stage this panel is of, for the function graph under it (run-graph.js)
      const does = stageDoes(stage.id);
      if (does) head.append(h("p", "detail-does", does));  // what this stage is for, for someone new to the run
      if (index !== m.current) {
        const back = h("button", "text-button", T("Back to current stage →"));
        back.type = "button";
        back.addEventListener("click", () => {
          selected = null;
          try { win.history.replaceState(null, "", win.location.pathname); } catch { /* ignore */ }
          render(lastView);
        });
        head.append(back);
      }
      const body = h("div", "detail-body");
      if (flow.now) body.append(h("p", "now", icon(st === "pending" ? "pending" : st), h("span", "", flow.now)));
      if (flow.items.length) {
        // What is settled (done or skipped, with nothing among its criteria that is not) says nothing a reader has
        // to act on: those items are one line that opens at a click, and what is open, running, failed or a gap
        // stands above it, each by itself. Before, a stage listed a dozen items of equal weight.
        // An item its maker marked (``stays``) is never folded: it is skipped, and it is the one sentence that says
        // why (a job with performance acceptance on whose project declares no performance).
        const settled = entry => !entry.stays && ["done", "skipped"].includes(entry.status)
          && !(entry.criteria || []).some(criterion => !["done", "skipped"].includes(criterion.status));
        const open = h("ol", "flow"), quiet = h("ol", "flow");
        for (const entry of flow.items) {
          const ol = settled(entry) ? quiet : open;
          const li = h("li", "flow-item kind-" + entry.kind + " s-" + entry.status);
          if (entry.rule && entry.kind !== "gate" && entry.kind !== "decision") li.title = entry.rule;
          const marker = h("span", "marker", entry.kind === "gate" || entry.kind === "decision"
            ? h("span", "diamond c-" + entry.status) : icon(entry.status));
          const main = h("div", "flow-main",
            h("div", "flow-line",
              entry.kind === "gate" ? h("span", "tag", T("GATE")) : entry.kind === "decision" ? h("span", "tag decision", T("DECISION")) : null,
              h("span", "flow-label", entry.label), entry.value ? h("span", "flow-value", entry.value) : null,
              // (An item that reports and is no step has no word of a step's state: ``plain``. Its mark still says how it stands.)
              entry.plain ? null : h("span", "flow-status c-" + entry.status, LABEL[entry.status] ? T(LABEL[entry.status]) : entry.status)));
          if (entry.rule && (entry.kind === "gate" || entry.kind === "decision")) main.append(h("div", "rule", entry.rule));
          // What an item says in a line of its own (what its owner can type about it), beside the rule in its tooltip.
          if (entry.tells) main.append(h("div", "rule", entry.tells));
          if (entry.criteria) main.append(h("ul", "criteria", ...entry.criteria.map(c => h("li", "", icon(c.status), c.label))));
          // Lists a reader opens (the commands of a pair's sessions, what a delivery lacks): closed as the page opens.
          for (const part of entry.folds || []) main.append(openList(stage.id + "-" + part.key, part.title, part.lines));
          li.append(marker, main);
          ol.append(li);
        }
        if (open.children.length) body.append(open);
        if (quiet.children.length) {
          const done = flow.items.filter(entry => settled(entry) && entry.status === "done").length, skipped = quiet.children.length - done;
          body.append(fold("settled-" + stage.id, [done ? T("{n} done", {n: done}) : "", skipped ? T("{n} skipped", {n: skipped}) : ""]
            .filter(Boolean).join(" · "), quiet));
        }
      }
      if (flow.chips && flow.chips.length) {
        // The records' own values (the contract and revisions in force, counters, the freeze's steps): for who looks for them.
        const dl = h("dl", "chips");
        for (const [label, value] of flow.chips) dl.append(h("div", "chip-box", h("dt", "", label), h("dd", "", value)));
        body.append(fold("values-" + stage.id, T("Recorded values") + " · " + flow.chips.length, dl));
      }
      if (flow.groups && flow.groups.length) {
        // Newest first, as the other tables: each group's heading, then a row for each of its requests.
        const groups = [];
        for (const group of flow.groups.map(entry => groupRows(entry, jobStrategy(view))).reverse()) {
          groups.push(h("p", "group-h", icon(group.status), h("span", "group-t", h("b", "", group.title),
            group.summary ? h("span", "group-sum", group.summary) : null)));
          groups.push(grid([T("Request"), T("Scope"), T("Role"), T("Status"), T("Candidate"), T("Changes"),
            group.speculating ? T("Comparison") : T("Merge"), T("Session")], group.rows.map(row => [["#" + row.request], [row.scope], [row.role],
            [row.status, "c-" + row.tone], [row.candidate], [row.changes], [row.what || "—", "wrap"], [sessionCell(row.session)]]), "requests"));
          for (const note of group.notes) groups.push(h("p", "table-note", note));
        }
        body.append(fold("groups", T("Parallel groups") + " · " + flow.groups.length, ...groups));
      }
      if (flow.rounds && flow.rounds.length) {
        const table = h("table", "rounds");
        // A job with performance acceptance on has one more column, before the decision that read it.
        const headers = flow.performance ? [...ROUND_HEADERS.slice(0, -1), "Performance", ...ROUND_HEADERS.slice(-1)] : ROUND_HEADERS;
        table.append(h("thead", "", h("tr", "", ...headers.map(t => h("th", "", T(t))))));
        const tbody = h("tbody");
        for (const row of roundRows(flow.rounds).reverse())
          tbody.append(h("tr", "", h("td", "", "#" + row.n), h("td", "", row.mode), h("td", "", row.author),
            h("td", "c-" + row.suiteStatus, row.suite), h("td", "", row.install),
            flow.performance ? h("td", "wrap" + (row.performanceStatus ? " c-" + row.performanceStatus : ""), row.performance || "—") : null,
            h("td", "", row.decision)));
        table.append(tbody);
        body.append(fold("rounds", T("Rounds") + " · " + flow.rounds.length, h("div", "table-wrap", table)));
      }
      if (flow.candidates) {
        const rows = candidateRows(flow.candidates, flow.selectedBy, ((view.progress || {}).limits || {}).candidate_checks_configured !== false).reverse();
        // Why a row shows evidence no run on its candidate made (decision 26), said once under the table.
        const reused = rows.some(row => row.reused) ? h("p", "table-note",
          T("Reused: observed on another candidate with the same files, contract, revisions and check environment. The job's tools count it for this candidate, so it was not observed again.")) : null;
        body.append(fold("candidates", T("Candidates") + " · " + rows.length, grid([T("Candidate"), T("Made by"), T("Retained checks"),
          T("Delivery checks"), T("Install"), T("Behavior"), ...(flow.performance ? [T("Performance")] : [])], rows.map(row => [[row.id], [row.made, "wrap"],
          [row.suite, "c-" + row.suiteStatus + (row.reused ? " wrap" : "")], [row.delivery, row.reused ? "wrap" : ""],
          [row.install, row.reused ? "wrap" : ""], [row.behavior, "c-" + row.behaviorStatus],
          ...(flow.performance ? [[row.performance || "—", "wrap" + (row.performanceStatus ? " c-" + row.performanceStatus : "")]] : [])])), reused));
      }
      if (flow.controller) {
        // A round that delegated names the stage it went up to by the page's title of that stage.
        const stageTitle = id => { const found = m.stages.find(stage => stage.id === id); return found ? T(found.title) : String(id ?? "?"); };
        const rows = controllerRows(flow.controller, stageTitle).reverse(), advised = rows.some(row => row.advice !== null);
        const metered = rows.some(row => row.usage !== null), stood = rows.some(row => row.stood);
        body.append(fold("controller", T("Controller rounds") + " · " + rows.length, grid([T("Round"), T("Answer"), T("Calls"), ...(metered ? [T("Tokens")] : []),
          ...(advised ? [T("Advice")] : []), ...(stood ? [T("Delivery then")] : [])], rows.map(row => [["#" + row.n], [row.answer], [row.calls, "wrap"],
          ...(metered ? [[row.usage || "—"]] : []), ...(advised ? [[row.advice]] : []), ...(stood ? [[row.stood || "—", "wrap"]] : [])]))));
      }
      for (const note of flow.notes) body.append(h("p", "", link(note, "button")));
      const here = m.job && index === m.current ? jobActions(m.job) : [];  // where the job is (06 once it ended)
      for (const action of [...flow.actions, ...here]) body.append(h("p", "", actionButton(action)));
      $("detail-main").replaceChildren(head, body);
      // The selection page lives in its own persistent frame so polling never reloads it; a newly linked review does.
      const embed = $("detail-embed"), frame = $("select-frame"), review = (view.review || {}).review_id || "";
      embed.hidden = !flow.embed;
      if (flow.embed && frame.dataset.review !== review) { frame.dataset.review = review; frame.setAttribute("src", "/select"); }
      if (m.job && frame.getAttribute("src")) { frame.removeAttribute("src"); delete frame.dataset.review; }
    }

    // When a request's session ran on its group's time line: a bar over the group's span, and its times.
    function sessionCell(session) {
      if (!session) return "—";
      const bar = h("i", "sess-bar");
      bar.style.left = session.left + "%";
      bar.style.width = session.width + "%";
      return h("span", "sess", h("span", "sess-track", bar), h("span", "sess-t", session.text));
    }

    // A table in the rounds table's style: translated headers, each cell as [text, class], and a class of the table's own.
    function grid(headers, rows, cls = "") {
      const table = h("table", "rounds" + (cls ? " " + cls : ""));
      table.append(h("thead", "", h("tr", "", ...headers.map(text => h("th", "", text)))));
      table.append(h("tbody", "", ...rows.map(cells => h("tr", "", ...cells.map(([text, cls]) => h("td", cls || "", text))))));
      return h("div", "table-wrap", table);
    }


    function fitFrame() {
      const frame = $("select-frame");
      try {
        const inner = frame.contentDocument && frame.contentDocument.documentElement;
        if (!inner) return;
        // The page sizes its chat by this window (the /select route's embedded style): inside the
        // frame, vh would be the frame's fitted height, which grows with the page it measures.
        inner.style.setProperty("--nanolize-view", Math.max(480, win.innerHeight || 0) + "px");
        frame.style.height = Math.max(900, inner.scrollHeight + 8) + "px";
      } catch { /* the frame is always same-origin */ }
    }

    function updateAgo(terminal) {
      const node = $("ago");
      if (!node) return;
      const live = node.parentElement;
      if (terminal) { node.textContent = T("Final"); return; }
      const seconds = Math.max(0, Math.round((Date.now() - lastOk) / 1000));
      live.classList.toggle("lost", failures > 2);
      node.textContent = failures > 2 ? T("Connection lost · retrying") : T("Live · updated {s}s ago", {s: seconds});
    }

    /* The owner's answer to a question of the job's controller, sent to the job's review as its controls are
       (run_dashboard relays it; ExecutionController.answer records it and runs nothing). True once recorded. */
    async function sendAnswer(ask, text) {
      try {
        const response = await win.fetch(ask.path, {method: "POST", headers: {"Content-Type": "application/json"},
          body: JSON.stringify({...ask.body, answer: text})});
        const reply = await response.json().catch(() => ({}));
        if (!response.ok) { win.alert(reply.error || T("The action failed")); return false; }
      } catch { win.alert(T("The action failed")); return false; }
      lastKey = ""; win.clearTimeout(timer); poll();
      return true;
    }

    function actionButton(action) {
      const busy = pending.has(action.path);
      const node = h("button", "button", busy ? T("Working…") : action.label);
      node.type = "button"; node.disabled = busy;
      node.addEventListener("click", async () => {
        if (pending.has(action.path) || action.confirm && !win.confirm(action.confirm)) return;
        pending.add(action.path); node.disabled = true; node.textContent = T("Working…");
        try {
          const response = await win.fetch(action.path, {method: "POST", headers: {"Content-Type": "application/json"},
            body: JSON.stringify(action.body || {})});
          const reply = await response.json().catch(() => ({}));
          if (!response.ok) win.alert(reply.error || T("The action failed"));
        } catch { win.alert(T("The action failed")); }
        finally { pending.delete(action.path); }
        lastKey = ""; win.clearTimeout(timer); poll();
      });
      return node;
    }
    async function poll() {
      if (stopped) return;  // a request settling after stop() restarts nothing
      const mine = ++generation;  // an action's poll supersedes one still in flight
      try {
        const response = await win.fetch("/api/run", {cache: "no-store", headers: {Accept: "application/json"}});
        if (response.status === 401) {
          // The page's service was started again and takes only the cookie it gives now. The link has to be
          // opened again by its user: a page that sent its key by itself would hand it to whatever answers
          // at this address, and the key, unlike the cookie, stays good.
          stopped = true;
          const n = $("notice"); n.hidden = false;
          n.textContent = T("This page's service was started again. Open the link nanolize gave for this run once more. The run itself is unaffected.");
          return;
        }
        if (!response.ok) throw new Error("HTTP " + response.status);
        const view = await response.json();
        if (mine !== generation) return;
        lastOk = Date.now(); failures = 0;
        $("notice").hidden = true;
        const key = JSON.stringify({...view, updated_at: null});
        lastView = view;
        if (key !== lastKey) { lastKey = key; render(view); } else updateAgo(view.model.terminal);
      } catch (error) {
        if (mine !== generation) return;
        failures += 1;
        if (failures > 2) { const n = $("notice"); n.hidden = false; n.textContent = T("The dashboard service is not responding. The run itself is unaffected."); }
      }
      timer = win.setTimeout(poll, lastView && lastView.model.terminal ? 30000 : 1000);  // live runs refresh every second
    }
    $("select-frame").addEventListener("load", () => {
      fitFrame();
      try {
        const inner = $("select-frame").contentDocument;
        if (inner && win.ResizeObserver) new win.ResizeObserver(fitFrame).observe(inner.documentElement);
      } catch { /* ignore */ }
    });
    const ticker = win.setInterval(() => { updateAgo(Boolean(lastView && lastView.model.terminal)); if (flowUI) flowUI.tick(); }, 1000);
    let frame = 0;
    win.addEventListener("resize", () => {
      win.cancelAnimationFrame(frame);
      frame = win.requestAnimationFrame(fitFrame);
    });
    // The names of stages, actors and tools (run_flow.catalog) do not change while the page is open.
    win.fetch("/api/catalog", {cache: "no-store", headers: {Accept: "application/json"}})
      .then(response => response.ok ? response.json() : null).catch(() => null)
      .then(value => { catalog = value; useCatalog(value, win.NanolizeRunFlow ? win.NanolizeRunFlow.T : undefined); if (lastView) render(lastView); });
    notifyToggle();
    poll();
    return {stop: () => { stopped = true; generation += 1; win.clearTimeout(timer); win.clearInterval(ticker); },
      refresh: () => { lastKey = ""; win.clearTimeout(timer); return poll(); }};
  }

  return {DISCOVER_STEPS, LABEL, ROLES, MODES, DECISIONS, REASONS, STOP_RULES, JOB_STATUS, TERMINAL, ROUND_HEADERS, LOCALES, ZH, ZH_NOUNS, ENUM_WORDS,
    GAPS, REQUIRE, EVIDENCE_KINDS, CLAIM_REASONS, BENCHMARK_LANGUAGES, COMMAND_REASONS, COMMAND_OUTCOMES, commandLines, PAGE_TEXT, setLocale, T, model, stageFlow, jobActions, pauseText, pauseNeeds, resultFacts, outcomeCriteria, endNote, endedText,
    KEEP_GROUPS, KEEP_GROUP_LABELS, KEEP_REASONS, CARRY_WHY, CARRY_KINDS, keptView, droppedView, droppedNote, sizeParts, sizeFacts, pairView, pairItem,
    deliveryNotes, carryCandidates, lacksView, joinsItem, PAIR_JOBS, PAIR_GATES, JOIN_STATUS, LACK_REASONS, LACK_KINDS, LACK_USERS, LACK_STATES, LACK_MARKERS,
    overall, runSpan, stepLimit, span, useCatalog, roundRows,
    candidateRows, controllerRows, groupRows, conditionText, stopText, adviceName, performanceText, claimLines, overall, timeline, tabState, tabIcon, start};
});
