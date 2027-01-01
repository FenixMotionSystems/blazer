import { describe, expect, test } from 'bun:test';
import {
  DROPDOWN_FILTER_THRESHOLD,
  dropdownNeedsFilter,
  filterDropdownOptions,
  type DropdownFilterOption,
} from './dropdownFilter';

/**
 * The Coder's repository field lists dozens of the person's repos, and a long
 * list with no box is a list you scroll and lose. The box narrows it: case and
 * accents do not matter, the word may sit anywhere in the row, and a repo is
 * findable by its own name even when the row spells it `owner/repo`.
 */
const REPOS: DropdownFilterOption[] = [
  { value: 'FenixMotionSystems/blazer', label: 'FenixMotionSystems/blazer' },
  { value: 'FenixMotionSystems/blazer-coder-playground', label: 'FenixMotionSystems/blazer-coder-playground' },
  { value: 'FenixMotionSystems/studio-deck', label: 'FenixMotionSystems/studio-deck' },
  { value: 'FenixMotionSystems/orbit-api', label: 'FenixMotionSystems/orbit-api' },
  { value: 'FenixMotionSystems/orbit-deck', label: 'FenixMotionSystems/orbit-deck' },
  { value: 'acme/correo', label: 'acme/correo' },
  { value: 'acme/Fénix-panel', label: 'acme/Fénix-panel' },
  { value: 'acme/lora-gimnasio', label: 'acme/lora-gimnasio' },
  { value: 'acme/kicad-mcp', label: 'acme/kicad-mcp' },
];

const values = (options: readonly DropdownFilterOption[]) => options.map((option) => option.value);

describe('filterDropdownOptions', () => {
  test('an empty filter leaves every option where it was', () => {
    expect(values(filterDropdownOptions(REPOS, ''))).toEqual(values(REPOS));
    expect(values(filterDropdownOptions(REPOS, '   '))).toEqual(values(REPOS));
  });

  test('a word narrows the list to the rows that contain it', () => {
    expect(values(filterDropdownOptions(REPOS, 'orbit'))).toEqual([
      'FenixMotionSystems/orbit-api',
      'FenixMotionSystems/orbit-deck',
    ]);
  });

  test('case does not matter', () => {
    expect(values(filterDropdownOptions(REPOS, 'ORBIT'))).toEqual(
      values(filterDropdownOptions(REPOS, 'orbit')),
    );
  });

  test('accents are folded off the word and off the row', () => {
    expect(values(filterDropdownOptions(REPOS, 'fenix-panel'))).toEqual(['acme/Fénix-panel']);
    expect(values(filterDropdownOptions(REPOS, 'FÉNIX-panel'))).toEqual(['acme/Fénix-panel']);
  });

  test('a repo is found by its own name, without the owner', () => {
    // The row is `owner/repo`, and nobody types the owner first.
    expect(values(filterDropdownOptions(REPOS, 'orbit-api'))).toEqual([
      'FenixMotionSystems/orbit-api',
    ]);
    expect(values(filterDropdownOptions(REPOS, 'deck'))).toEqual([
      'FenixMotionSystems/studio-deck',
      'FenixMotionSystems/orbit-deck',
    ]);
  });

  test('the word may sit in the middle of a row', () => {
    expect(values(filterDropdownOptions(REPOS, 'coder'))).toEqual([
      'FenixMotionSystems/blazer-coder-playground',
    ]);
  });

  test('every word has to match, in any order', () => {
    expect(values(filterDropdownOptions(REPOS, 'acme correo'))).toEqual(['acme/correo']);
    expect(values(filterDropdownOptions(REPOS, 'correo acme'))).toEqual(['acme/correo']);
    expect(values(filterDropdownOptions(REPOS, 'acme orbit'))).toEqual([]);
  });

  test('a filter nobody answers is an empty list, not the whole catalogue', () => {
    expect(filterDropdownOptions(REPOS, 'no-existe-este-repo')).toEqual([]);
  });

  test('punctuation is text, not a pattern', () => {
    // The box is a plain text box: `(` is a character someone may type, and a
    // repo name may hold it. A half-typed regex used to empty the list and
    // report an error; a plain filter just finds nothing.
    expect(filterDropdownOptions(REPOS, 'o(')).toEqual([]);
    expect(filterDropdownOptions([{ value: 'a(b', label: 'a(b' }], 'a(')).toEqual([
      { value: 'a(b', label: 'a(b' },
    ]);
    expect(filterDropdownOptions(REPOS, '.*')).toEqual([]);
  });

  test('the label is searched too, not only the value', () => {
    const options: DropdownFilterOption[] = [
      { value: 'xiaomi-token-plan-ams/mimo-v2.6-flash', label: 'mimo-v2.6-flash · Xiaomi Token Plan (Europe)' },
      { value: 'local/ornith-1.5-35b', label: 'ornith-1.5-35b · Local model' },
    ];
    expect(values(filterDropdownOptions(options, 'europe'))).toEqual([
      'xiaomi-token-plan-ams/mimo-v2.6-flash',
    ]);
  });
});

describe('dropdownNeedsFilter', () => {
  test('a list of eight is read, not filtered; nine is filtered', () => {
    expect(DROPDOWN_FILTER_THRESHOLD).toBe(8);
    expect(dropdownNeedsFilter(0)).toBe(false);
    expect(dropdownNeedsFilter(8)).toBe(false);
    expect(dropdownNeedsFilter(9)).toBe(true);
  });
});
