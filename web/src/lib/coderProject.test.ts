import { describe, test, expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import { I18N } from './i18n';

const JOB_FORM = readFileSync(
  new URL('./components/coder/JobForm.svelte', import.meta.url),
  'utf8',
);

// DA5, task 5: a coder job can belong to a project. It is optional — the form
// works exactly as before without one — and when it is there the job reads that
// project's knowledge and memory.
describe('a coder job can belong to a project (DA5, task 5)', () => {
  test('the form offers the projects and sends the chosen one', () => {
    expect(JOB_FORM).toContain('copy.jobProject');
    expect(JOB_FORM).toContain('app.projects');
    expect(JOB_FORM).toContain('project: project || undefined');
    expect(I18N.es.jobProject).toBe('Proyecto (opcional)');
    expect(I18N.en.jobProject).toBe('Project (optional)');
  });

  test('no project is a real choice, and it is the default', () => {
    expect(JOB_FORM).toContain("value: ''");
    expect(JOB_FORM).toContain('copy.noProject');
    expect(I18N.es.noProject).toBe('Sin proyecto');
    expect(I18N.en.noProject).toBe('No project');
  });

  test('the form loads the projects when it opens', () => {
    expect(JOB_FORM).toContain('fetchProjects');
  });
});
