import type { Task } from './tasks';

export const sampleTasks: Task[] = [
  {
    id: 'task-1',
    title: 'Fix Search Bar',
    status: 'todo',
    points: 3,
    tags: ['ui', 'search'],
  },
  {
    id: 'task-2',
    title: 'Draft release notes',
    status: 'doing',
    points: 2,
    tags: ['docs', 'release'],
  },
  {
    id: 'task-3',
    title: 'Ship auth patch',
    status: 'done',
    points: 5,
    tags: ['backend', 'urgent'],
  },
];
