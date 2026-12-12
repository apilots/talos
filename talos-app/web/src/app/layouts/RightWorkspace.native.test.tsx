// @vitest-environment jsdom
import { act, fireEvent, screen, within } from "@testing-library/react";
import { expect, it } from "vitest";
import { show, fixture } from "./AppLayout.test-utils";
import { useAppStore } from "@/shared/store/app-store";
const native=(revision:number,ids:string[],revealTabId:string|null=null)=>({sessionId:"layout-session",revision,revealTabId,error:null,tabs:ids.map(id=>({id,title:`Browser ${id}`,url:"https://example.test/",back:false,forward:false,loading:false}))});
const start = (revision: number, sessionId = "session") => ({
  ...native(revision, ["1", "2"]), agentStart: { sessionId, tabId: "2" },
});

it("opens the agent target in the existing split without taking focus, then respects collapse", () => {
  show();
  const store = useAppStore.getState();
  const chat = screen.getByRole("link", { name: "Files page" });
  chat.focus();
  act(() => {
    store.setWorkspaceWidth(430);
    store.syncDesktopBrowser(native(1, ["1", "2"]));
    store.syncDesktopBrowser(start(2), "split");
    store.syncDesktopBrowser(native(3, ["1", "2"]));
  });
  const panel = screen.getByRole("dialog", { name: "Right workspace" });
  expect(panel).toHaveAttribute("data-presentation", "split");
  expect(panel).toHaveStyle({ "--workspace-width": "430px" });
  expect(within(panel).getByRole("tab", { name: "Browser 2" })).toHaveAttribute("aria-selected", "true");
  expect(chat).toHaveFocus();
  fireEvent.click(screen.getByRole("button", { name: /^Hide workspace/ }));
  act(() => {
    store.syncDesktopBrowser(native(4, ["1", "2", "3"]));
    store.syncDesktopBrowser(start(2), "split");
  });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  act(() => store.syncDesktopBrowser(start(5), "split"));
  expect(screen.getByRole("dialog")).toBeVisible();
});

it("does not open another session or replace an open preview", () => {
  show();
  const store = useAppStore.getState();
  act(() => store.syncDesktopBrowser(start(1, "other-session"), "split"));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "View browser" })).not.toBeInTheDocument();
  act(() => store.openWorkspaceWindow({ kind: "file", fileId: "review" }));
  act(() => store.syncDesktopBrowser(start(2), "split"));
  expect(screen.getByRole("region", { name: "Markdown preview" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: /^Hide workspace/ }));
  act(() => store.syncDesktopBrowser(native(3, ["1", "2"])));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

it("offers the agent tab on narrow screens and opens the modal only on request", () => {
  fixture.wide = false;
  show();
  const store = useAppStore.getState();
  act(() => store.syncDesktopBrowser(start(1), "hint"));
  act(() => store.syncDesktopBrowser(native(2, ["1", "2"])));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "View browser" }));
  expect(screen.getByRole("dialog")).toHaveAttribute("data-presentation", "modal");
  expect(screen.getByRole("tab", { name: "Browser 2" })).toHaveFocus();
  fireEvent.click(screen.getByRole("button", { name: /^Hide workspace/ }));
  expect(screen.queryByRole("button", { name: "View browser" })).not.toBeInTheDocument();
});

it("does not open or focus the workspace when Agent pages arrive in the background",()=>{
 show();const office=screen.getByRole("link",{name:"Files page"});office.focus();
 act(()=>useAppStore.getState().syncDesktopBrowser(native(1,["1"])));
 expect(office).toHaveFocus();expect(screen.queryByRole("dialog",{name:"Right workspace"})).not.toBeInTheDocument();
 expect(screen.getByRole("button",{name:"Show workspace (1 open windows)"})).toBeInTheDocument();
});
it("reveals an explicitly requested page, then preserves chat focus through Agent close and navigation",()=>{
 show();act(()=>useAppStore.getState().openWorkspaceWindow({kind:"file",fileId:"review"}));
 act(()=>useAppStore.getState().syncDesktopBrowser(native(1,["1"],"1")));
 const workspace=screen.getByRole("dialog",{name:"Right workspace"});expect(within(workspace).getByRole("tab",{name:"Browser 1"})).toHaveFocus();
 const office=screen.getByRole("link",{name:"Files page"});office.focus();
 act(()=>useAppStore.getState().syncDesktopBrowser(native(2,["1","2"])));expect(office).toHaveFocus();
 act(()=>useAppStore.getState().syncDesktopBrowser(native(3,["2"])));expect(office).toHaveFocus();
 fireEvent.click(within(workspace).getByRole("tab",{name:"Browser 2"}));expect(within(workspace).getByRole("tab",{name:"Browser 2"})).toHaveFocus();
});

it.each(["tab", "close"])("recovers the surviving tab when Agent removal retires its focused %s", kind => {
 show();act(()=>useAppStore.getState().syncDesktopBrowser(native(1,["1","2"],"1")));
 const workspace=screen.getByRole("dialog",{name:"Right workspace"});
 within(workspace).getByRole(kind==="tab"?"tab":"button",{name:kind==="tab"?"Browser 1":"Close Browser 1"}).focus();
 act(()=>useAppStore.getState().syncDesktopBrowser(native(2,["2"])));
 expect(within(workspace).getByRole("tab",{name:"Browser 2"})).toHaveFocus();
});

it("preserves focus moved to chat before a native close request completes", async () => {
 show();act(()=>useAppStore.getState().syncDesktopBrowser(native(1,["1","2"],"1")));
 const workspace=screen.getByRole("dialog",{name:"Right workspace"});
 let finish!:()=>void;const pending=new Promise<null>(resolve=>{finish=()=>resolve(null);});
 fixture.browserRequest.mockReturnValueOnce(pending);
 const close=within(workspace).getByRole("button",{name:"Close Browser 1"});close.focus();fireEvent.click(close);
 const office=screen.getByRole("link",{name:"Files page"});office.focus();
 await act(async()=>{finish();await pending;});
 act(()=>useAppStore.getState().syncDesktopBrowser(native(2,["2"])));
 expect(office).toHaveFocus();
});
