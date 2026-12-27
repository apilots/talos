import { useConnectionSettings } from "@/features/connection";
import { MemoryViews } from "@/features/memory";

export function MemoryPage() {
  const { connection } = useConnectionSettings();
  const canEdit = connection.authStatus === "open" || connection.authStatus === "authenticated";
  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-[1180px] p-4 md:p-8">
        <MemoryViews canEdit={canEdit} />
      </div>
    </div>
  );
}
