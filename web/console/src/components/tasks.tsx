import {
  FileText,
  FolderOpen,
  Globe,
  Mail,
  MessagesSquare,
  NotebookPen,
  Palette,
  Presentation,
  Sheet,
  SquareTerminal,
  type LucideIcon,
} from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { type Template, activityName, humanize, useTemplates } from "@/lib/console";
import { PageHeading, SourceNote } from "./console";

const GROUPS: Record<string, { label: string; icon: LucideIcon }> = {
  outlook: { label: "Mail and calendar", icon: Mail },
  chat: { label: "Team chat", icon: MessagesSquare },
  word: { label: "Word", icon: FileText },
  excel: { label: "Excel", icon: Sheet },
  powerpoint: { label: "PowerPoint", icon: Presentation },
  notepad: { label: "Notepad", icon: NotebookPen },
  wordpad: { label: "WordPad", icon: FileText },
  paint: { label: "Paint", icon: Palette },
  explorer: { label: "Files", icon: FolderOpen },
  edge: { label: "Web", icon: Globe },
  powershell: { label: "PowerShell", icon: SquareTerminal },
};

// The task name's prefix groups chat (run in Edge) and word_revise_and_mail (ends in Outlook) by what a person would call them.
const groupOf = (t: Template) => t.task.split("_")[0];

// `about` is written for the planner: a plain sentence, then "param: ..." notes. Keep the sentence.
function summary(t: Template) {
  const cut = Math.min(
    ...t.params.map((p) => t.about.indexOf(`. ${p}:`) + 1).filter((i) => i > 0),
    t.about.length,
  );
  return t.about.slice(0, cut).trim();
}

export function Tasks() {
  const state = useTemplates();
  const templates = state.data ?? [];
  const groups = Object.keys(GROUPS)
    .concat([...new Set(templates.map(groupOf))].filter((g) => !GROUPS[g]))
    .map((g) => [g, templates.filter((t) => groupOf(t) === g)] as const)
    .filter(([, list]) => list.length);
  return (
    <div>
      <PageHeading title="Tasks">
        {templates.length
          ? `${templates.length} activities a persona can be planned to do on its workstation.`
          : "Activities a persona can be planned to do on its workstation."}
      </PageHeading>
      <SourceNote state={state} />
      <div className="flex flex-col gap-12">
        {groups.map(([g, list]) => {
          const { label, icon: Icon } = GROUPS[g] ?? { label: humanize(g), icon: FileText };
          return (
            <section key={g} aria-labelledby={`tasks-${g}`} className="grid items-start gap-x-12 gap-y-3 lg:grid-cols-[14rem_1fr]">
              <h2
                id={`tasks-${g}`}
                className="flex items-center gap-2.5 text-xl font-semibold tracking-tight font-stretch-80% lg:sticky lg:top-18"
              >
                <Icon className="size-5 shrink-0 text-primary" aria-hidden />
                {label}
                <span className="font-normal text-muted-foreground tabular-nums">{list.length}</span>
              </h2>
              <ul className="divide-y border-y">
                {list.map((t) => (
                  <li key={t.task} className="grid gap-x-8 gap-y-1 py-3.5 md:grid-cols-[15rem_1fr]">
                    <div className="flex flex-col items-start gap-1.5">
                      <h3 className="font-medium">{activityName(t.task)}</h3>
                      {t.capability && <Badge variant="outline">{t.capability}</Badge>}
                    </div>
                    <div className="min-w-0 space-y-1">
                    <p className="max-w-prose text-sm">{summary(t)}</p>
                    <p className="text-xs break-words text-muted-foreground tabular-nums">
                      <code>{t.task}</code>
                      {t.budget_minutes && ` · up to ${t.budget_minutes} min`}
                      {t.params.length > 0 && ` · ${t.params.map(humanize).join(", ")}`}
                    </p>
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          );
        })}
      </div>
    </div>
  );
}
