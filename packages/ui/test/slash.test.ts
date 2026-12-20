import { describe, expect, it } from "vitest";

import { claudeCommands, needsArg, profileModelChoices, slashItems, unknownCommand } from "../src/chat/slash";

describe("대화 보기 / 명령", () => {
  const past = [
    { value: "aaaa-1111", label: "알림 개수 배지", desc: "3시간 전" },
    { value: "bbbb-2222", label: "Windows 브라우저 칸", desc: "2일 전" },
  ];

  it("지난 대화가 있으면 /resume 이 제목 목록으로 이어지고, 고르면 id 를 붙여 보낸다", () => {
    const cmds = claudeCommands(undefined, undefined, past);
    expect(needsArg("/resume", cmds)?.name).toBe("resume");
    expect(slashItems("/resume ", cmds)?.map((i) => [i.label, i.text, i.send])).toEqual([
      ["알림 개수 배지", "/resume aaaa-1111", true],
      ["Windows 브라우저 칸", "/resume bbbb-2222", true],
    ]);
    // 제목이나 id 앞머리로 찾는다
    expect(slashItems("/resume windows", cmds)?.map((i) => i.text)).toEqual(["/resume bbbb-2222"]);
    expect(slashItems("/resume aaaa", cmds)?.map((i) => i.text)).toEqual(["/resume aaaa-1111"]);
    expect(unknownCommand("/resume aaaa-1111", cmds)).toBeNull();
  });

  it("지난 대화를 받지 못했으면 /resume 은 목록에 없는 명령이다 (원본에서 잇는다)", () => {
    const cmds = claudeCommands();
    expect(needsArg("/resume", cmds)).toBeNull();
    expect(unknownCommand("/resume", cmds)).toBe("/resume");
  });

  it("claude 가 알려 준 스킬은 내장 명령 뒤에 잇고, 이름이 겹치면 내장 명령을 둔다", () => {
    const cmds = claudeCommands(undefined, undefined, [], [
      { name: "thuthi:setup", desc: "점검" },
      { name: "clear", desc: "겹치는 이름" },
    ]);
    expect(cmds.filter((c) => c.name === "clear").map((c) => c.desc)).toEqual(["대화를 비우고 새로 시작"]);
    expect(slashItems("/setup", cmds)?.map((i) => [i.text, i.send])).toEqual([["/thuthi:setup", true]]);
    expect(unknownCommand("/thuthi:setup", cmds)).toBeNull();
  });

  it("/exit 는 목록에 있고 바로 보낸다", () => {
    expect(slashItems("/exi", claudeCommands())?.map((i) => [i.text, i.send])).toEqual([["/exit", true]]);
  });

  it("프로파일 모델 목록은 상태 줄 고르기에 쓰고, 비면 기본 모델 하나를 둔다", () => {
    expect(profileModelChoices([{ id: "deepseek-v4.1-flash", name: "DeepSeek V4.1 Flash" }, { id: "x", name: "" }, { id: "x" }])).toEqual([
      { value: "deepseek-v4.1-flash", desc: "DeepSeek V4.1 Flash" },
      { value: "x", desc: "x" },
    ]);
    expect(profileModelChoices([], "deepseek-v4.1-flash")).toEqual([{ value: "deepseek-v4.1-flash", desc: "deepseek-v4.1-flash" }]);
    expect(profileModelChoices([], "")).toEqual([{ value: "default", desc: "공급자 기본" }]);
  });
});

describe("claude 터미널 화면의 입력창 읽기", () => {
  const rule = "─".repeat(60);
  it("가로줄 사이의 글을 읽고, 접힌 줄의 들여쓰기를 뗀다", async () => {
    const { tuiInputBox } = await import("../src/chat/timeline");
    const screen = ["⏺ 답", "", rule, "❯ 첫 글이에요 길게 써서", "  다음 줄로 접혔어요", rule, "  5h – │ 7d 1%", "  ⏵⏵ bypass permissions on"].join("\n");
    expect(tuiInputBox(screen)).toBe("첫 글이에요 길게 써서\n다음 줄로 접혔어요");
    expect(tuiInputBox([rule, "❯ ", rule].join("\n"))).toBe("");
    // 입력창이 없는 화면(묻는 창 등)
    expect(tuiInputBox("Do you want to proceed?\n❯ 1. Yes")).toBeNull();
  });
});

describe("버려진 갈래 가리기", () => {
  it("같은 앞 줄의 사용자 글이 또 오면 앞의 것부터 그 사이를 뺀다", async () => {
    const { dropAbandoned } = await import("../src/chat/timeline");
    const u = (id: string, parent: string | null, text = id) => ({ type: "user" as const, id, at: 0, text, parent });
    const a = (id: string) => ({ type: "assistant" as const, id, at: 0, text: id });
    // u1 → 답 → (u2 보냈다 멈춰 되돌림) → u3 가 u2 와 같은 앞 줄에 붙는다
    const got = dropAbandoned([u("u1", "root"), a("a1"), u("u2", "a1"), a("partial"), u("u3", "a1"), a("a3")]);
    expect(got.map((i) => i.id)).toEqual(["u1", "a1", "u3", "a3"]);
    // 앞 줄을 모르는 글(옛 데몬)은 그대로 둔다
    expect(dropAbandoned([u("x", null), u("y", null)]).map((i) => i.id)).toEqual(["x", "y"]);
  });
});

describe("스킬 · 명령 묶음", () => {
  it("정의된 곳으로 묶고, 플러그인 것은 한 묶음에 모아 설치 범위를 적는다", async () => {
    const { commandTags } = await import("../src/chat/slash");
    expect(commandTags({ name: "brand", kind: "skill", source: "project" })).toEqual({ group: "프로젝트", kind: "스킬", scope: "" });
    expect(commandTags({ name: "ship", kind: "command", source: "user" })).toEqual({ group: "사용자", kind: "명령", scope: "" });
    expect(commandTags({ name: "docx", kind: "skill", source: "account" })).toEqual({ group: "계정", kind: "스킬", scope: "" });
    expect(commandTags({ name: "thuthi:setup", kind: "skill", source: "user", plugin: "thuthi" })).toEqual({ group: "플러그인", kind: "스킬", scope: "사용자" });
    expect(commandTags({ name: "x:y", kind: "command", source: "local", plugin: "x" })).toEqual({ group: "플러그인", kind: "명령", scope: "로컬" });
    // 옛 데몬
    expect(commandTags({ name: "thuthi:setup" })).toEqual({ group: "플러그인", kind: "", scope: "" });
    expect(commandTags({ name: "docx" })).toEqual({ group: "스킬 · 명령", kind: "", scope: "" });
  });

  it("목록은 묶음끼리 모인다 (묶음 안에서는 앞머리가 맞는 것이 먼저)", async () => {
    const { claudeCommands, slashItems } = await import("../src/chat/slash");
    const cmds = claudeCommands(undefined, undefined, [], [
      { name: "thuthi:design-x", desc: "", group: "플러그인" },
      { name: "design", desc: "", group: "프로젝트" },
      { name: "docx", desc: "", group: "계정" },
      { name: "mydesign", desc: "", group: "프로젝트" },
    ]);
    expect(slashItems("/design", cmds)?.map((i) => [i.label, i.group])).toEqual([
      ["/design", "프로젝트"],
      ["/mydesign", "프로젝트"],
      ["/thuthi:design-x", "플러그인"],
    ]);
    expect(slashItems("/", cmds)?.map((i) => i.group).filter((g, i, a) => g !== a[i - 1])).toEqual(["내장", "프로젝트", "플러그인", "계정"]);
  });
});

describe("문장 중간의 / 명령", () => {
  it("앞에 글이 있어도 커서 앞이 `/낱말` 토큰이면 목록을 띄우고 그 자리만 바꾼다", async () => {
    const { slashContext, claudeCommands } = await import("../src/chat/slash");
    const cmds = claudeCommands(undefined, undefined, [], [{ name: "demo-video", desc: "시연 영상", group: "플러그인" }]);
    const text = "이거 고치고 /demo 결과 보여 줘";
    const ctx = slashContext(text, cmds, "이거 고치고 /demo".length);
    expect(ctx?.start).toBe("이거 고치고 ".length);
    expect(ctx?.end).toBe("이거 고치고 /demo".length);
    expect(ctx?.items.map((i) => i.text)).toEqual(["/demo-video"]);
    // 줄바꿈 뒤도 같은 토큰으로 본다
    expect(slashItems("첫 줄\n/zzz", cmds)).toEqual([]);
    expect(slashItems("첫 줄\n/demo", cmds)?.map((i) => i.text)).toEqual(["/demo-video"]);
    // 글 가운데 글자라도 토큰이 아닌 `/` 뒤(글자 안)면 목록이 없다
    expect(slashItems("a/demo", cmds)).toBeNull();
  });

  it("문장 중간에서도 값 목록은 커맨드 토큰부터 바꾼다", async () => {
    const { slashContext, claudeCommands } = await import("../src/chat/slash");
    const cmds = claudeCommands(undefined, undefined, [], []);
    const text = "앞글 /model son 뒤글";
    const caret = "앞글 /model son".length;
    const ctx = slashContext(text, cmds, caret);
    expect(ctx?.start).toBe("앞글 ".length);
    expect(ctx?.end).toBe("앞글 /model son".length);
    expect(ctx?.items.map((i) => i.text)).toEqual(["/model sonnet"]);
  });
});
