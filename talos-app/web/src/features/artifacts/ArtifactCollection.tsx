import { useRef, useState } from "react";
import { ArrowUpRight, Layers, LayoutGrid, List, Plus, RefreshCw, Search, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate } from "react-router-dom";
import { classifyFile, formatFileMeta, formatFileSize } from "@/features/files/file-format";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useAppStore } from "@/shared/store/app-store";
import { workspaceWindowKey } from "@/shared/store/workspace-window";
import { Button } from "@/shared/ui/Button";
import { Input } from "@/shared/ui/Input";
import { Select } from "@/shared/ui/Select";
import { useCollection, useOriginLabels, libraryPath, type LibraryView, type Owner } from "./collection";
import { useFileActions } from "./useFileActions";
import { FileGlyph, FileSummary, Thumbnail } from "./Thumbnail";
import { ItemActions, previewFile } from "./FileActions";
import "./artifacts.css";

type Props = Owner & { compact?: boolean; active?: boolean; initialView?: LibraryView; projectId?: string };

function useDayGroups(rows: ReturnType<typeof useCollection>["rows"], category: string, needle: string) {
  const { t, i18n } = useTranslation("files");
  const today = new Date();
  const yesterday = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1);
  const groups = new Map<string, typeof rows>();
  for (const row of rows) {
    const { entry, file } = row;
    if (category !== "all" && (!file || category !== classifyFile(file))) continue;
    if (needle && ![file?.originalFilename, entry?.title, ...file?.tags ?? []].some(v => v?.toLowerCase().includes(needle))) continue;
    const timestamp = entry?.createdAt ?? file?.createdAt;
    if (timestamp == null) continue;
    const date = new Date(timestamp * 1000);
    const label = date.toDateString() === today.toDateString() ? t("today")
      : date.toDateString() === yesterday.toDateString() ? t("yesterday")
      : date.getFullYear() === today.getFullYear() ? formatFileMeta(timestamp, i18n.language)
      : date.toLocaleDateString(i18n.language);
    const items = groups.get(label) ?? [];
    items.push(row);
    groups.set(label, items);
  }
  return groups;
}

export function ArtifactCollection({ compact = false, active = true, initialView = "all", projectId, ...owner }: Props) {
  const { t } = useTranslation("files");
  const navigate = useNavigate();
  const input = useRef<HTMLInputElement>(null);
  const [selected, setSelected] = useState(initialView);
  const [list, setList] = useState(false);
  const [search, setSearch] = useState("");
  const [category, setCategory] = useState("all");
  const [project, setProject] = useState(projectId ? `id:${projectId}` : "all");
  const { sessionId, nodeId } = owner;
  const publications = useCollection({
    ...owner, ...(selected === "artifacts" && project === "none" ? { withoutProject: true }
      : selected === "artifacts" && project.startsWith("id:") ? { projectId: project.slice(3) } : {}),
  }, "artifacts", active);
  const view = selected === "artifacts" && publications.supported === false ? "all" : selected;
  const published = view === "artifacts";
  const files = useCollection(owner, view === "attachments" ? view : "all", active && !published);
  const { query, rows, count, error, refresh: reload } = published ? publications : files;
  // Only annotate exact matches. The File list owns membership, pagination and dates.
  const origins = new Map(publications.query.isSuccess
    ? publications.rows.flatMap(row => row.file ? [[row.file.fileId, row.entry] as const] : []) : []);
  const { projects, projectName, sessionName } = useOriginLabels(nodeId, active && !compact && (published || origins.size > 0));
  const { upload, remove, download } = useFileActions(owner);
  const selectedId = useAppStore(state => {
    if (!state.workspaceOpen) return;
    const tab = state.workspaceWindows.find(w => (w.kind === "file" || w.kind === "fileDetails")
      && w.nodeId === nodeId && workspaceWindowKey(w) === state.workspaceActiveKey);
    if (tab?.kind === "file" || tab?.kind === "fileDetails") return tab.fileId;
  });
  const needle = search.trim().toLowerCase();
  const filtered = category !== "all" || !!needle;
  const groups = useDayGroups(rows, category, needle);
  const refresh = () => {
    void reload();
    if (!published && publications.supported !== false) void publications.refresh();
  };
  const reset = () => { setSearch(""); setCategory("all"); setProject("all"); };
  const projectOptions = [{ value: "all", label: t("projects") }, { value: "none", label: t("noProject") },
    ...projects.data?.map(p => ({ value: `id:${p.id}`, label: p.name })) ?? []];
  if (!projectOptions.some(p => p.value === project)) projectOptions.push({ value: project, label: t("project") });

  return <section className={compact ? "artifact-library is-compact" : "artifact-library"} aria-label={t("pageLabel")}>
    <div className="artifact-body">
      <div className="artifact-tabs">
        {(["all", "attachments", "artifacts"] as const).map(tab =>
          <button key={tab} aria-pressed={view === tab} disabled={tab === "artifacts" && publications.supported === false}
            onClick={() => { setSelected(tab); reset(); }}>
            {t(tab)}
            {tab === "artifacts" && compact && publications.supported && publications.query.isSuccess &&
              <span>{publications.count}{publications.query.hasNextPage && "+"}</span>}
          </button>)}
        {compact ? <Button variant="ghost" className="ml-auto size-8 p-0" aria-label={t("refresh")} title={t("refresh")}
          disabled={query.isFetching} onClick={refresh}><RefreshCw size={16} /></Button>
          : <><input ref={input} type="file" hidden onChange={event => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file) upload.mutate(file, { onSuccess: () => {
              reset();
              setSelected("all");
              if (sessionId || projectId || initialView !== "all") void navigate(libraryPath({ nodeId }));
            } });
          }} />
          <Button className="ml-auto h-9 rounded-lg px-3" disabled={upload.isPending} onClick={() => input.current?.click()}>
            <Plus size={16} />{t(upload.isPending ? "uploading" : "upload")}
          </Button></>}
      </div>
      {!compact && <>
        <div className="artifact-filters">
          <label className="relative min-w-0 flex-1">
            <Search aria-hidden size={16} className="absolute left-3 top-2.5 text-muted" />
            <Input type="search" aria-label={t(published ? "search" : "searchPlaceholder")} placeholder={t(published ? "search" : "searchPlaceholder")} className="h-9 rounded-lg bg-hover py-1 pl-10" value={search} onChange={e => setSearch(e.target.value)} />
          </label>
          {published && <Select className="h-9 w-auto max-w-[35%] rounded-lg" aria-label={t("projects")} value={project} onValueChange={setProject} options={projectOptions} />}
          <Select className="h-9 w-auto max-w-[35%] rounded-lg" aria-label={t("types")} value={category} onValueChange={setCategory}
            options={["all", "image", "document", "code", "data", "media"].map(value => ({ value, label: value === "all" ? t("types") : t(`categories.${value}`) }))} />
          <div className="ml-auto flex gap-0.5">
            {[LayoutGrid, List].map((Icon, i) => <Button key={i} variant="ghost" className="size-9 rounded-lg p-0 aria-pressed:bg-selected aria-pressed:text-ink"
              title={t(i ? "listView" : "gridView")} aria-label={t(i ? "listView" : "gridView")} aria-pressed={list === !!i}
              onClick={() => setList(!!i)}><Icon size={17} /></Button>)}
          </div>
        </div>
        {sessionId && <Link className="mt-3 inline-flex max-w-full items-center gap-2 rounded-lg bg-selected px-3 py-2 text-xs"
          to={libraryPath({ nodeId }, view)} title={t("clear")}><span className="truncate">{sessionName(sessionId)}</span><X size={14} /></Link>}
      </>}
      {upload.error && <p role="alert" className="mt-3 text-sm text-danger">{userVisibleErrorMessage(upload.error, t("uploadError"))}</p>}
      {error ? <div role="alert" className="my-6 text-center text-sm text-danger">
          {userVisibleErrorMessage(error, t("loadingError"))}
          <Button variant="ghost" onClick={refresh}>{t("refresh")}</Button></div>
        : query.isPending ? <div role="status" aria-label={t("loading")} className={compact || list ? "mt-5 grid gap-3" : "artifact-grid mt-8"}>
        {Array.from({ length: compact ? 2 : 6 }, (_, i) => <div key={i} className={compact || list
          ? "h-16 rounded-lg bg-hover motion-safe:animate-pulse" : "aspect-[1.34] rounded-xl bg-hover motion-safe:animate-pulse"} />)}
      </div>
        : !groups.size && <div className="flex flex-col items-center gap-2 py-20 text-center text-sm">
          <Layers className="mb-2 text-muted" size={30} strokeWidth={1.4} />
          <strong>{t(filtered || (published && project !== "all") ? "matches" : published ? "empty" : view === "attachments" ? "noAttachments" : "noFilesTitle")}</strong>
          {filtered || (published && project !== "all") ? <Button variant="ghost" onClick={reset}>{t("clear")}</Button>
            : <p className="text-muted">{t(published ? "hint" : view === "attachments" ? "attachmentHint" : "noFilesDetail")}</p>}
        </div>}
      {Array.from(groups, ([day, items]) => <section key={day} className="artifact-day">
        <h2>{day}</h2>
        <div className={compact || list ? "artifact-list" : "artifact-grid"}>
          {items.map(row => {
            const { file } = row;
            const key = row.entry ? [row.entry.artifactId, row.entry.revision].join(":") : file?.fileId;
            if (!file) return <p key={key} className="py-4 text-sm text-muted">{[row.entry.title, t("deleted")].filter(Boolean).join(" · ")}</p>;
            const entry = row.entry ?? origins.get(file.fileId);
            const origin = !compact && entry ? [projectName(entry), entry.origin.sessionId && sessionName(entry.origin.sessionId)].filter(Boolean).join(" · ") : t(`categories.${classifyFile(file)}`);
            return <article className="artifact-item" key={key} data-selected={selectedId === file.fileId}>
              <button className="artifact-open" aria-label={file.originalFilename} title={file.originalFilename} onClick={() => previewFile(file, owner)}>
                <Thumbnail file={file} owner={owner} />
                <span className="artifact-copy">
                  <span className="artifact-name"><FileGlyph file={file} /><span className="truncate">{file.originalFilename}</span></span>
                  <span className="artifact-meta">
                    {compact ? <FileSummary file={file} timestamp={row.entry?.createdAt ?? file.createdAt} />
                      : <><span className="truncate">{origin}</span><span>{formatFileSize(file.sizeBytes)}</span></>}
                  </span>
                </span>
              </button>
              <ItemActions item={{ file, entry }} owner={owner} compact={compact} remove={remove} download={download} />
            </article>;
          })}
        </div>
      </section>)}
      {!error && query.hasNextPage && <div className="my-5 text-center text-xs text-muted">
        {filtered && <p>{t("loadedFilesNotice", { count })}</p>}
        <Button variant="ghost" disabled={query.isFetching} onClick={() => void query.fetchNextPage()}>{t(query.isFetchingNextPage ? "loadingMore" : "loadMore")}</Button>
      </div>}
      {compact && <Link to={libraryPath(owner, view)} className="mt-5 inline-flex items-center gap-2 text-sm text-muted hover:text-ink">{t("openLibrary")}<ArrowUpRight size={14} /></Link>}
    </div>
  </section>;
}
