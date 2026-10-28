export type FailureKind = 'preparation' | 'input' | 'trap' | 'config' | 'limit';

export class WorkbenchError extends Error {
  readonly failure: FailureKind;

  constructor(failure: FailureKind, message: string) {
    super(message);
    this.name = 'WorkbenchError';
    this.failure = failure;
  }
}
