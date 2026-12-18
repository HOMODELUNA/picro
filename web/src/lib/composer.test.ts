import { describe, expect, it } from "vitest";

import { classifyInput, slashMenu, type ServerCommand } from "./composer";

describe("classifyInput", () => {
  it("reads a leading slash as the command it names", () => {
    expect(classifyInput("/compact")).toEqual({ kind: "compact", instructions: null });
    expect(classifyInput("/compact focus on the parser")).toEqual({
      kind: "compact",
      instructions: "focus on the parser",
    });
    expect(classifyInput("/name Docs pass")).toEqual({ kind: "name", name: "Docs pass" });
    expect(classifyInput("/session")).toEqual({ kind: "session" });
  });

  it("reads a skill command with and without arguments", () => {
    expect(classifyInput("/skill:pdf-tools")).toEqual({
      kind: "skill",
      name: "pdf-tools",
      args: "",
    });
    expect(classifyInput("/skill:pdf-tools extract page 2")).toEqual({
      kind: "skill",
      name: "pdf-tools",
      args: "extract page 2",
    });
  });

  it("reads a leading bang as a shell command, and two as a silent one", () => {
    expect(classifyInput("!ls -la")).toEqual({
      kind: "shell",
      command: "ls -la",
      intoContext: true,
    });
    expect(classifyInput("!!git status")).toEqual({
      kind: "shell",
      command: "git status",
      intoContext: false,
    });
    expect(classifyInput("!  ")).toEqual({ kind: "shell", command: "", intoContext: true });
  });

  it("sends a multi-line message to the model whatever it starts with", () => {
    // A snippet pasted into the composer is prose, not a command.
    expect(classifyInput("/compact\nbut also explain this")).toEqual({
      kind: "prompt",
      text: "/compact\nbut also explain this",
    });
    expect(classifyInput("!echo hi\nthen this")).toEqual({
      kind: "prompt",
      text: "!echo hi\nthen this",
    });
  });

  it("sends a plain message to the model", () => {
    expect(classifyInput("hello")).toEqual({ kind: "prompt", text: "hello" });
    expect(classifyInput("  hello  ")).toEqual({ kind: "prompt", text: "hello" });
    expect(classifyInput("   ")).toEqual({ kind: "prompt", text: "" });
  });

  it("expands a template through the server, keeping its arguments", () => {
    expect(classifyInput("/greet world", ["greet"])).toEqual({
      kind: "prompt",
      text: "/greet world",
    });
  });

  it("names the commands the page cannot run and the ones it does not know", () => {
    expect(classifyInput("/fork")).toEqual({ kind: "unsupported", name: "fork" });
    expect(classifyInput("/nope")).toEqual({ kind: "unknown", name: "nope" });
    expect(classifyInput("/").kind).toBe("unknown");
  });
});

describe("slashMenu", () => {
  const server: ServerCommand[] = [
    { name: "greet", description: "say hi", source: "prompt" },
    { name: "skill:pdf-tools", description: "read a pdf", source: "skill" },
  ];

  it("opens for a draft that starts with a slash and nothing else", () => {
    const all = slashMenu("/", server);
    expect(all?.map((candidate) => candidate.name)).toContain("/compact");
    expect(all?.map((candidate) => candidate.name)).toContain("/skill:pdf-tools");
    expect(all?.map((candidate) => candidate.name)).toContain("/greet");
  });

  it("matches prefix first, then names that contain the query", () => {
    const matches = slashMenu("/co", server);
    expect(matches?.[0].name).toBe("/compact");
    // `skill:pdf-tools` has no `co`; `/session` does not either.
    expect(matches?.map((candidate) => candidate.name)).toEqual(["/compact"]);
  });

  it("closes once a space starts the command's arguments", () => {
    expect(slashMenu("/compact ", server)).toBeNull();
    expect(slashMenu("hi", server)).toBeNull();
    expect(slashMenu("!", server)).toBeNull();
  });

  it("offers a template by its name and a skill by its skill: name", () => {
    expect(slashMenu("/gre", server)?.map((candidate) => candidate.insert)).toEqual(["/greet"]);
    expect(slashMenu("/pdf", server)?.map((candidate) => candidate.insert)).toEqual([
      "/skill:pdf-tools",
    ]);
  });
});
