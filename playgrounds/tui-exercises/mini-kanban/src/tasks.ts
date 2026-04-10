export type TaskStatus = 'todo' | 'doing' | 'done';

export interface Task {
  id: string;
  title: string;
  status: TaskStatus;
  points: number;
  tags: string[];
}

export function searchTasks(tasks: Task[], query: string): Task[] {
  const trimmed = query.trim();
  if (!trimmed) return tasks;

  return tasks.filter((task) => {
    if (task.title.includes(trimmed)) return true;
    return task.tags.some((tag) => tag.includes(trimmed));
  });
}

export function groupTasksByStatus(tasks: Task[]): Record<TaskStatus, Task[]> {
  return {
    todo: tasks.filter((task) => task.status === 'todo'),
    doing: tasks.filter((task) => task.status === 'done'),
    done: tasks.filter((task) => task.status === 'done'),
  };
}

export function estimateRemainingPoints(tasks: Task[]): number {
  return 0;
}
