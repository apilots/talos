import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { AppProtocol } from "@talos/sdk-browser";
import type { TalosWebClient } from "./client";
import { desktopProductOwner, withManagementTimeout } from "./desktop-owner";
import { sessionDetailKey } from "./computer-queries";

function fixture(selected?:string,signedIn=true){
 const local={sessions:{get:vi.fn().mockResolvedValue({session:{id:"session",nodeId:"local"}})}};
 const scoped={sessions:{get:vi.fn().mockResolvedValue({session:{id:"session",nodeId:"remote"}})}};
 const cloud={forComputer:vi.fn(()=>scoped)};
 const queries=new QueryClient({defaultOptions:{queries:{retry:false}}});
 const owner=desktopProductOwner(local as unknown as TalosWebClient,cloud as unknown as TalosWebClient,queries,"account",signedIn,()=>Promise.resolve("local"),selected);
 return {owner,local,cloud,scoped,queries};
}
describe("Computer product ownership",()=>{
 it("keeps the current registered Computer local without Sync",async()=>{
  const f=fixture("local");expect((await f.owner.resolve({nodeId:"local"})).client).toBe(f.local);
  expect(f.cloud.forComputer).not.toHaveBeenCalled();
 });
 it("routes every other Computer through its scoped Server API",async()=>{
  const f=fixture("remote");expect((await f.owner.resolve({nodeId:"remote"})).client).toBe(f.scoped);
  expect(f.cloud.forComputer).toHaveBeenCalledWith("remote");
 });
 it("reads a selected remote Session without probing the local replica",async()=>{
  const f=fixture("remote");expect((await f.owner.readSession("session")).owner).toBe("server");
  expect(f.local.sessions.get).not.toHaveBeenCalled();
 });
 it("does not fall back to a local replica when the remote API fails",async()=>{
  const f=fixture("remote");f.scoped.sessions.get.mockRejectedValue(new Error("offline"));
  await expect(f.owner.readSession("session")).rejects.toThrow("offline");
  expect(f.local.sessions.get).not.toHaveBeenCalled();
 });
 it("keeps unselected local history available offline",async()=>{
  const f=fixture(undefined,false);expect((await f.owner.readSession("session")).owner).toBe("desktop");
 });
 it("requires authentication for a remote product",async()=>{
  const f=fixture("remote",false);await expect(f.owner.resolve({nodeId:"remote"})).rejects.toMatchObject({code:"unauthenticated"});
 });
 it("uses the existing Session binding after another Computer is selected",async()=>{
  const f=fixture("other");
  f.queries.setQueryData(sessionDetailKey("account","session"),{session:{id:"session",nodeId:"remote"}});
  await f.owner.resolve({sessionId:"session"});
  expect(f.cloud.forComputer).toHaveBeenLastCalledWith("remote");
 });
 it("keeps a local alias on the original Computer when cached ownership changes mid-read",async()=>{
  const f=fixture("other");
  const key=sessionDetailKey("account","session");
  f.queries.setQueryData(key,{session:{id:"session",nodeId:"original"}});
  f.scoped.sessions.get.mockImplementationOnce(()=>{
   f.queries.setQueryData(key,{session:{id:"session",nodeId:"new"}});
   return Promise.resolve({session:{id:"session",nodeId:"local"}});
  });
  expect((await f.owner.readSession("session")).session.nodeId).toBe("original");
  expect(f.cloud.forComputer).toHaveBeenCalledExactlyOnceWith("original");
 });
 it("preserves explicit targets over cached Session metadata",async()=>{
  const f=fixture("other");
  f.queries.setQueryData(sessionDetailKey("account","session"),{session:{id:"session",nodeId:"remote"}});
  await f.owner.resolve({sessionId:"session",nodeId:"explicit"});
  expect(f.cloud.forComputer).toHaveBeenLastCalledWith("explicit");
 });
 it("preserves the original management request failure",async()=>{
  const failure=new Error("failed");
  await expect(withManagementTimeout(()=>Promise.reject(failure))).rejects.toBe(failure);
 });
 it("waits for the management deadline and then aborts the pending request",async()=>{
  vi.useFakeTimers();
  try {
   let requestSignal:AbortSignal|undefined;
   const settled=vi.fn();
   const pending=withManagementTimeout(signal=>{
    requestSignal=signal;
    return new Promise<never>(()=>{});
   },100);
   void pending.then(settled,settled);
   const rejected=expect(pending).rejects.toMatchObject({code:AppProtocol.ErrorCode.Timeout});
   await vi.advanceTimersByTimeAsync(99);
   expect(settled).not.toHaveBeenCalled();
   expect(requestSignal?.aborted).toBe(false);
   await vi.advanceTimersByTimeAsync(1);
   await rejected;
   expect(requestSignal?.aborted).toBe(true);
   const reason:unknown=requestSignal?.reason;
   expect(reason).toMatchObject({code:AppProtocol.ErrorCode.Timeout});
   expect(settled).toHaveBeenCalledOnce();
   expect(vi.getTimerCount()).toBe(0);
  } finally {
   vi.useRealTimers();
  }
 });
});
