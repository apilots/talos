import {EventEmitter} from "node:events";
import {afterEach,expect,it,vi} from "vitest";
vi.mock("electron",()=>({
 BaseWindow:class extends EventEmitter {
  setMenuBarVisibility=vi.fn();
  destroyed=false;contentView=Object.assign(new EventEmitter(),{addChildView:vi.fn()});getContentSize(){return [1100,700];}isDestroyed(){return this.destroyed;}
  destroy(){this.destroyed=true;this.emit("closed");}
 },
 WebContentsView:class {
  webContents=Object.assign(new EventEmitter(),{isDestroyed:()=>false,close:vi.fn()});setBounds=vi.fn();
 },
}));
import {createDesktopWindow,desktopWindows,isDesktopRenderer} from "./desktop-window";
afterEach(()=>{desktopWindows.clear();vi.unstubAllGlobals();});
it.each(["linux","darwin"] as const)("owns a trusted view with native geometry on %s",platform=>{
 vi.stubGlobal("process",Object.create(process,{platform:{value:platform}}));
 const product=createDesktopWindow({width:1100,height:700},{sandbox:true});
 if(platform==="linux") expect(product.window.setMenuBarVisibility).toHaveBeenCalledExactlyOnceWith(false);
 else expect(product.window.setMenuBarVisibility).not.toHaveBeenCalled();
 expect(product.window.contentView.addChildView).toHaveBeenCalledWith(product.view);
 expect(product.view.setBounds).toHaveBeenLastCalledWith({x:0,y:0,width:1100,height:700});
 expect(isDesktopRenderer(product.view.webContents)).toBe(true);
 expect(isDesktopRenderer({isDestroyed:()=>false} as Electron.WebContents)).toBe(false);
 vi.spyOn(product.window,"getContentSize").mockReturnValue([1100,673]);
 product.window.contentView.emit("bounds-changed");expect(product.view.setBounds).toHaveBeenLastCalledWith({x:0,y:0,width:1100,height:673});
});
it("allows the product document to cancel closing and destroys the native window after unload",()=>{
 const {window,view}=createDesktopWindow({},{}),contents=view.webContents,event={preventDefault:vi.fn()};
 window.emit("close",event);expect(event.preventDefault).toHaveBeenCalledOnce();
 expect(view.webContents.close).toHaveBeenCalledWith({waitForBeforeUnload:true});expect(window.isDestroyed()).toBe(false);
 vi.spyOn(contents,"isDestroyed").mockReturnValue(true);
 Object.defineProperty(view,"webContents",{value:undefined});
 contents.emit("destroyed");expect(window.isDestroyed()).toBe(true);expect(desktopWindows.size).toBe(0);
 expect(contents.close).toHaveBeenCalledOnce();
});
it("closes its trusted contents when the native window is destroyed directly",()=>{
 const {window,view}=createDesktopWindow({},{});window.destroy();
 expect(view.webContents.close).toHaveBeenCalledWith({waitForBeforeUnload:false});expect(isDesktopRenderer(view.webContents)).toBe(false);
});
