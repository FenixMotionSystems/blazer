// Whether ANY session belonging to this project currently has generation
// in flight — used to repurpose the sidebar's blinking project dot away from
// its previous (wrong) meaning of "has an agent configured" (a static fact
// that has no business blinking) toward "something is happening right now".
export function isProjectGenerating(
  project: { sessions: { id: string }[] },
  generatingSessions: Set<string>,
): boolean {
  return project.sessions.some((s) => generatingSessions.has(s.id));
}
