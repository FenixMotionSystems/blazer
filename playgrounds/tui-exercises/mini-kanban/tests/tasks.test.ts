import { describe, expect, it } from 'bun:test';

import { sampleTasks } from '../src/sample-data';
import { estimateRemainingPoints, groupTasksByStatus, searchTasks } from '../src/tasks';

describe('mini kanban lab', () => {
  it('finds tasks case-insensitively by title', () => {
    const result = searchTasks(sampleTasks, 'search');
    expect(result.map((task) => task.id)).toEqual(['task-1']);
  });

  it('keeps doing tasks in the doing bucket', () => {
    const grouped = groupTasksByStatus(sampleTasks);
    expect(grouped.doing.map((task) => task.id)).toEqual(['task-2']);
  });

  it('sums only todo + doing points as remaining work', () => {
    expect(estimateRemainingPoints(sampleTasks)).toBe(5);
  });
});
